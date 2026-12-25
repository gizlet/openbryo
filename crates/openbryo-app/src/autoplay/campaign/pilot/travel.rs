//! Resolve named story objectives, authored landmarks and live portal paths.
use super::{active, dist, Goal, Pilot, Vec3, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};
use openbryo_world::{portal::PortalNode, rpg::ActorAiState};

// Follow the caravan approach and motel parking lot, then the highways via
// El Dorado and the 188 Trading Post. A direct walk crosses a Cazador nest.
pub(super) const MOTEL: [u32; 2] = [0x0016_50b0, 0x000b_af5e];
pub(super) const BOULDER: [u32; 3] = [0x0015_5953, 0x000e_7d95, 0x000c_df06];
pub(super) const FREESIDE: [u32; 2] = [0x000e_7795, 0x000f_4cbd];
pub(super) const STRIP_GATE: u32 = 0x0011_6425;
const SUITE_INTERCOM: u32 = 0x0012_9556;
pub(super) const SWANK: u32 = 0x0011_5f07;

// Rejoin the travelled highway south of the wind farm's Cazador nest. The
// east face of Ranger Station Echo drops off sharply. Follow the shallow
// pass north of Coyote Mines and the wash to the north edge of the cove.
// Offsets from map landmarks aim the stick along bends between markers.
pub(super) const HIGHWAYMAN: u32 = 0x15492c;
const SNYDER: u32 = 0x1549d3;
const MINES: u32 = 0x154cf0;
const ECHO: u32 = 0x1132cb;
const COVE: u32 = 0x12b3c7;
const COVE_ROAD: &[(u32, f32, f32)] = &[
    (HIGHWAYMAN, 0., 0.),
    // Climb north of the wreck onto the saddle between the geckos and
    // both bighorner herds. Stay on the eastern ridge past the scrub,
    // then turn down the wash toward Snyder Prospector Camp.
    (HIGHWAYMAN, 1216., 944.),
    (HIGHWAYMAN, 1824., 976.),
    (HIGHWAYMAN, 2080., 1148.),
    (HIGHWAYMAN, 2040., 3172.),
    (HIGHWAYMAN, 2668., 3372.),
    (HIGHWAYMAN, 2784., 3792.),
    (HIGHWAYMAN, 6880., 4432.),
    (HIGHWAYMAN, 8416., 3920.),
    (HIGHWAYMAN, 9184., 3792.),
    (HIGHWAYMAN, 10336., 2256.),
    (HIGHWAYMAN, 10336., 336.),
    (HIGHWAYMAN, 9952., -48.),
    (HIGHWAYMAN, 9568., -176.),
    (SNYDER, 2256., 1744.),
    (SNYDER, 1872., -48.),
    (SNYDER, 400., -112.),
    (SNYDER, 720., -3120.),
    (SNYDER, 1104., -3504.),
    (SNYDER, 1424., -5296.),
    (SNYDER, 2130., -5810.),
    (MINES, 1870., 4560.),
    // Stay above the cliff on the north side, then turn downhill at the
    // gap between the rocks. The NAVM edge to Echo enters a closed ledge.
    (MINES, 2256., 3600.),
    (MINES, 4144., 1872.),
    (MINES, 4912., 1904.),
    (MINES, 6320., 2320.),
    (MINES, 6608., 2224.),
    (MINES, 7184., 1776.),
    (MINES, 7632., 880.),
    (MINES, 7792., 624.),
    (MINES, 8432., -112.),
    (MINES, 9584., -112.),
    (ECHO, 81., -8684.),
    (COVE, -2200., 9360.),
    (COVE, 0., 0.),
];

pub(super) fn canyon_bend(leg: usize) -> bool {
    COVE_ROAD.get(leg).is_some_and(|&(id, dx, _)| match id {
        HIGHWAYMAN => dx != 0.,
        SNYDER | ECHO => true,
        MINES => dx > 1870.,
        _ => false,
    })
}

fn cove_road(v: &View<'_>, leg: &mut usize) -> Result<Option<(u32, Goal)>, String> {
    let foot = v
        .world
        .ok_or("Missing world on the approach to the cove")?
        .player
        .foot_pos;
    while let Some(&(id, dx, dy)) = COVE_ROAD.get(*leg) {
        let marker = v
            .esm
            .find_map_marker_by_id(id)
            .ok_or_else(|| format!("Missing southern road marker {id:08X}"))?;
        let bend = Vec3::new(marker.pos[0] + dx, marker.pos[1] + dy, foot.z);
        if dist(foot, bend) > if canyon_bend(*leg) { 72. } else { 320. } {
            return Ok(Some((id, Goal::Reach(bend))));
        }
        println!(
            "[route] southern road leg={} marker={id:08X} foot={foot:?}",
            *leg
        );
        *leg += 1;
    }
    Ok(None)
}

pub(super) const FERRYMAN: u32 = 0x12fcb4;
const FORT_REGION: u32 = 0x1375e1;

// The two docks share a worldspace. Lucullus's iGate records his end of the
// crossing and stays set when the player leaves by fast travel.
fn in_fort_region(esm: &crate::EsmIndex, interior: bool, world: &str, pos: [f32; 3]) -> bool {
    let world = esm.find_world(world).map(|w| w.form_id);
    openbryo_formats::esm::player_in_region(esm, FORT_REGION, interior, world, pos) == Some(true)
}

pub(super) fn arrived_at_fort(v: &View<'_>) -> bool {
    v.world.is_some_and(|w| {
        in_fort_region(
            v.esm,
            w.scene.is_interior,
            &w.world_edid,
            w.player.foot_pos.to_array(),
        )
    })
}

pub(super) fn seeking_fort(v: &View<'_>, q: &QuestRecord) -> bool {
    let objective = match q.edid.as_str() {
        "VMQ02" => 1,
        "VMQYesMan01" => 15,
        "VMQHouse1" => 12,
        _ => return false,
    };
    active(v, q.form_id, objective)
}

pub(super) fn to_cove(v: &View<'_>, q: &QuestRecord) -> bool {
    seeking_fort(v, q) && !arrived_at_fort(v)
}

fn caravan(
    v: &View<'_>,
    route: &[u32],
    leg: &mut usize,
    radius: f32,
) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    while let Some(&rid) = route.get(*leg) {
        let position = v
            .esm
            .find_map_marker_by_id(rid)
            .map(|m| m.pos)
            .or_else(|| v.esm.persistent_positions.get(&rid).copied())
            .ok_or_else(|| format!("Missing road marker {rid:08X}"))?;
        let mut pos = Vec3::from_array(position);
        if rid == BOULDER[0] || rid == BOULDER[1] {
            // Stay west of the hostiles at the station, then east of the
            // fire ants by the dry lake before turning for the ruins.
            let service = v
                .esm
                .find_map_marker_by_id(BOULDER[0])
                .ok_or("Missing El Dorado service station")?
                .pos[0];
            let lake = v
                .esm
                .find_map_marker_by_id(BOULDER[1])
                .ok_or("Missing El Dorado dry lake")?
                .pos[0];
            pos.x = service
                + if rid == BOULDER[0] {
                    (lake - service) * 0.23
                } else {
                    0.0
                };
        }
        // Get all the way to the western shoulder before turning north-east.
        // Cutting this bend early exposes the player to fire at the pumps.
        let radius = if rid == BOULDER[0] {
            radius.min(160.)
        } else {
            radius
        };
        if dist(w.player.foot_pos, pos) >= radius {
            return Ok(Some((rid, Goal::Reach(pos))));
        }
        *leg += 1;
    }
    Ok(None)
}

/// Named openers cover cases where a quest only appears after the first
/// conversation. These are pointers into QOBJ, never coordinates or stage writes.
pub(super) fn objective<'a>(v: &View<'a>, q: &'a QuestRecord) -> Option<&'a QuestObjective> {
    let visible = |o: &&QuestObjective| active(v, q.form_id, o.index) && !o.target_refs.is_empty();
    // Prefer the live invitation over a parallel optional hostile objective
    // or an unrelated faction marker in Side Bets.
    if let Some(index) = super::nellis::recruitment_step(v, q) {
        return q
            .objectives
            .iter()
            .filter(visible)
            .find(|o| o.index == index);
    }
    let order: &[i32] = match q.edid.as_str() {
        "VMS16" => &[70, 65, 10, 20, 30, 40, 45, 50, 60, 5],
        "VMS16b" => &[70, 10, 15, 20, 60],
        "VMQ01" => &[60, 50, 45, 40, 36, 34, 30, 20],
        "VMQTops" => &[43, 40, 60, 65, 20, 10, 5],
        "VMS29" => &[90, 75, 70, 51, 50, 41, 40, 10],
        // The Lucky 38 terminals can also advertise the VIP keycard.
        // Keep Moore's active assignment when the courier can use Science.
        "VMQ05" if super::takeover::ncr_access(v, q) => &[45, 40],
        // The chip can unlock the return conversation while the takeover
        // marker is still live. Follow the offered conversation first.
        "VMQYesMan01" => &[15, 10, 36, 50, 60, 70],
        "VMQHouse1" => &[12, 20, 25, 26, 27],
        "VMQHouse3" => &[45, 47, 40, 42],
        "VMQHouse4" => &[52, 53, 50],
        "VMQHouse5" => &[64, 62, 60],
        "VMQHouse6" => &[72, 71, 70],
        "VMQHouse7" => &[78, 76],
        "VMQ02" => &[25],
        "VMQYesMan02" => super::side_bets::ORDER,
        "VHDLegionBattle" => &[41, 40, 30, 20, 10],
        "vHDBattleController" => &[45, 10],
        // The substation may already be marked when the courier accepts
        // protection duty. Finish the visit before leaving the dam.
        "VMQYesMan03" if super::republic::grant::duty(v, q) => &[75],
        "VMQYesMan03" => &[100, 90, 80, 77],
        _ => &[],
    };
    for index in order {
        if let Some(o) = q
            .objectives
            .iter()
            .filter(visible)
            .find(|o| o.index == *index)
        {
            if q.edid == "VMQ01" && o.index == 40 {
                // Town markers lead to Novac. Follow the witness's actual
                // cell after arrival, even when he walks indoors mid-approach.
                if let Some(witness) = q.objectives.iter().find(|o| o.index == 45) {
                    let arrived = v
                        .esm
                        .find_map_marker_by_edid_or_name("NovacMapMarker")
                        .is_some_and(|m| v.rpg.discovered_map_markers.contains(&m.form_id));
                    if arrived
                        || v.world.is_some_and(|w| {
                            w.runtimes.iter().any(|rt| {
                                witness.target_refs.contains(&rt.form_id) && rt.is_alive_active()
                            })
                        })
                    {
                        return Some(witness);
                    }
                }
            }
            return Some(o);
        }
    }
    if let Some(o) = q.objectives.iter().filter(visible).max_by_key(|o| o.index) {
        return Some(o);
    }
    let index = match q.edid.as_str() {
        "VMS16" if v.stage("VMS16") == 0 => {
            return v
                .esm
                .find_quest_by_edid("VMQ01")?
                .objectives
                .iter()
                .find(|o| o.index == 20)
        }
        "VMS16" | "VMQHouse1" => 5,
        "VMS16b" => 20,
        "VMQ01" | "VMS23" => 30,
        // The ambassador offers the next assignment after hearing the report.
        "VMS29" if v.stage("VMS29") == 0 => 41,
        "VMQTops" if v.rpg.quest_stage(q.form_id) == 20 => 20,
        "VMQTops" => 10,
        "VMQ02" if super::fort::next_briefing(v, q) => return None,
        "VMQ02" => 1,
        "VMQYesMan01" => {
            return v
                .esm
                .find_quest_by_edid("VMQYesManFailsafe")?
                .objectives
                .iter()
                .find(|o| o.index == 5)
        }
        _ => return None,
    };
    q.objectives.iter().find(|o| o.index == index)
}

// Power-plant office doors on two floors can share exactly the same XY.
// Prefer the nearer entrance in space while keeping outdoor road distances.
fn door_distance(foot: Vec3, door: Vec3, indoor: bool) -> f32 {
    if indoor {
        door.sub(foot).length()
    } else {
        dist(foot, door)
    }
}

pub(in super::super) fn target(
    v: &View<'_>,
    id: u32,
    attack: bool,
    loot: bool,
) -> Option<(Goal, f32)> {
    let w = v.world?;
    let scene = &w.scene;
    let foot = w.player.foot_pos;
    if !v.rpg.is_ref_enabled(v.esm, id)
        || (!loot && v.rpg.dead_actors.contains(&id))
        || v.rpg.picked_up_refs.contains(&id)
    {
        return None;
    }
    if let Some((i, rt)) = w.runtimes.iter().enumerate().find(|(_, rt)| {
        rt.form_id == id && (rt.is_alive_active() || (loot && rt.state == ActorAiState::Dead))
    }) {
        let goal = if rt.is_alive_active() && (attack || rt.hostile) {
            Goal::Shoot(rt.world_aabb.center())
        } else {
            Goal::Actor(i)
        };
        return Some((goal, dist(foot, rt.pos)));
    }
    if let Some((i, d)) = scene
        .doors
        .iter()
        .enumerate()
        .find(|(_, d)| d.form_id == id)
    {
        return Some((Goal::Door(i), dist(foot, d.pos)));
    }
    if let Some((i, d)) = scene
        .swing_doors
        .iter()
        .enumerate()
        .find(|(_, d)| d.refr_form_id == id)
    {
        return Some((Goal::SwingDoor(i), dist(foot, d.pos)));
    }
    if let Some((i, t)) = scene
        .terminals
        .iter()
        .enumerate()
        .find(|(_, t)| t.form_id == id)
    {
        return Some((Goal::Terminal(i), dist(foot, t.pos)));
    }
    if let Some((i, a)) = scene
        .world_items
        .iter()
        .enumerate()
        .find(|(_, a)| a.form_id == id)
    {
        return Some((Goal::WorldItem(i), dist(foot, a.pos)));
    }
    if let Some((i, c)) = scene
        .containers
        .iter()
        .enumerate()
        .find(|(_, c)| c.form_id == id)
    {
        return Some((Goal::Container(i), dist(foot, c.pos)));
    }
    if let Some((i, a)) = scene
        .activators
        .iter()
        .enumerate()
        .find(|(_, a)| a.form_id == id)
    {
        return Some((Goal::Activator(i), dist(foot, a.pos)));
    }
    if let Some(t) = scene.triggers.iter().find(|t| t.form_id == id) {
        return Some((Goal::Reach(t.pos), dist(foot, t.pos)));
    }
    if let Some(m) = scene.markers.iter().find(|m| m.form_id == id) {
        return Some((Goal::Reach(m.pos), dist(foot, m.pos)));
    }
    let here = if scene.is_interior {
        PortalNode::from_scene(scene, v.esm)?
    } else {
        PortalNode::Worldspace(v.esm.find_world(&w.world_edid)?.form_id)
    };
    let (there, pos) = if let Some(a) = v.rpg.world_actors.get(id) {
        if a.is_dead && !loot {
            return None;
        }
        (
            PortalNode::from_cell_id(v.esm, a.cell_id)?,
            Vec3::from_array(a.pos),
        )
    } else if let Some(marker) = v.esm.find_map_marker_by_id(id) {
        (
            PortalNode::Worldspace(marker.world_id),
            Vec3::from_array(marker.pos),
        )
    } else if let Some(a) = v.esm.persistent_actors.get(&id) {
        (
            PortalNode::from_owner(v.esm, a.home_owner)?,
            Vec3::from_array(a.home_pos),
        )
    } else {
        (
            PortalNode::from_owner(v.esm, *v.esm.door_owners.get(&id)?)?,
            Vec3::from_array(*v.esm.persistent_positions.get(&id)?),
        )
    };
    if here == there {
        return Some((Goal::Reach(pos), dist(foot, pos)));
    }
    let path = w.radiant.portal_graph.as_ref()?.find_portal_path_nodes(
        here,
        there,
        Some(foot),
        Some(pos),
    )?;
    let hop = path.first()?;
    // A parallel XTEL can be closer and usable while the BFS door is locked
    // or disabled. Only consider doors leading to the *same* next graph node.
    if let Some((index, door)) = scene
        .doors
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            v.esm
                .door_owners
                .get(&d.dest_door_ref_id)
                .and_then(|&owner| PortalNode::from_owner(v.esm, owner))
                == Some(hop.to_node)
                && v.rpg.is_ref_enabled(v.esm, d.form_id)
                && v.rpg
                    .effective_lock(d.form_id, d.lock)
                    .is_none_or(|l| l.key_form_id.is_some_and(|key| v.rpg.item_count(key) > 0))
        })
        .min_by(|(_, a), (_, b)| {
            door_distance(foot, a.pos, scene.is_interior).total_cmp(&door_distance(
                foot,
                b.pos,
                scene.is_interior,
            ))
        })
    {
        return Some((
            Goal::Door(index),
            door_distance(foot, door.pos, scene.is_interior),
        ));
    }
    if scene.doors.iter().any(|d| d.form_id == hop.door_ref_id) {
        return None;
    }
    Some((Goal::Reach(hop.door_pos), dist(foot, hop.door_pos)))
}

impl Pilot {
    pub(super) fn travel(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        obj: Option<&QuestObjective>,
    ) -> Result<Option<(u32, Goal)>, String> {
        let Some(w) = v.world else { return Ok(None) };
        let id = q.form_id;
        if self.custody.waiting(v) {
            // The normal marker watchdog also bounds the equipment handoff.
            return Ok(Some((
                super::debrief::STRIP_GATE,
                Goal::Reach(w.player.foot_pos),
            )));
        }
        if let Some(waypoint) = self.restock.goal(v, q, obj.map_or(-1, |o| o.index))? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = self.caesar.goal(v, q, obj.map_or(-1, |o| o.index))? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = super::dam::goal(v, q, obj.map_or(-1, |o| o.index))? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = super::debrief::goal(v, q)? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = self.visit.goal(v, q)? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = super::weather::goal(v, q)? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = super::regulators::goal(v, q)? {
            return Ok(Some(waypoint));
        }
        if q.edid == "VMQYesMan01" {
            if let Some(waypoint) = super::lucky38::gallery(v)? {
                return Ok(Some(waypoint));
            }
        }
        if let Some((rid, goal)) =
            super::takeover::goal(&mut self.penthouse_walk, v, q, obj.map_or(-1, |o| o.index))?
        {
            return Ok(strip_gate(v, goal).or(Some((rid, goal))));
        }
        if matches!(
            q.edid.as_str(),
            "VMQHouse1"
                | "VMQHouse3"
                | "VMQHouse4"
                | "VMQHouse5"
                | "VMQHouse6"
                | "VMQHouse7"
                | "VMQHouse8"
        ) {
            if let Some(waypoint) = super::lucky38::house_goal(v, obj.map_or(-1, |o| o.index))? {
                return Ok(Some(waypoint));
            }
        }
        if let Some((rid, goal)) = self.substation.goal(v, q, obj.map_or(-1, |o| o.index))? {
            return Ok(strip_gate(v, goal).or(Some((rid, goal))));
        }
        if matches!(q.edid.as_str(), "VMQYesMan02" | "VMQYesMan03") {
            let floor = super::side_bets::destination(v, id, obj.map_or(-1, |o| o.index));
            if let Some(floor) = floor {
                if let Some(waypoint) = super::lucky38::elevator(v, floor)? {
                    return Ok(Some(waypoint));
                }
            }
        }
        if super::lucky38::investigating(v, q.form_id) {
            if let Some((rid, goal)) = super::republic::omertas::goal(v)? {
                return Ok(strip_gate(v, goal).or(Some((rid, goal))));
            }
        }
        if let Some(waypoint) = self.terrace.goal(v, q, obj.map_or(-1, |o| o.index))? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = self.nellis.goal(v, q)? {
            return Ok(Some(waypoint));
        }
        if let Some(waypoint) = self.valley.goal(v, q, obj.map_or(-1, |o| o.index))? {
            return Ok(Some(waypoint));
        }
        if let Some((rid, goal)) = self.republic.goal(v, q, obj)? {
            return Ok(strip_gate(v, goal).or(Some((rid, goal))));
        }
        if let Some((rid, goal)) = super::kings::goal(v, q, obj) {
            return Ok(strip_gate(v, goal).or(Some((rid, goal))));
        }
        if to_cove(v, q) && !w.scene.is_interior {
            if w.world_edid == "WastelandNV" {
                if let Some(stop) = cove_road(v, &mut self.cove_leg)? {
                    return Ok(Some(stop));
                }
                // On the first trip the ferryman starts the crossing quest.
                // The boat itself need not be enabled until the boatman accepts.
                if let Some((goal, _)) = target(v, FERRYMAN, false, false) {
                    return Ok(Some((FERRYMAN, goal)));
                }
            } else if let Some(legion) = v.esm.find_quest_by_edid("VMQ02") {
                // Marker 1 contains the three gate placements for leaving the
                // Strip and Freeside. The other quests point only to the cove.
                if active(v, legion.form_id, 1) {
                    if let Some(route) = legion.objectives.iter().find(|o| o.index == 1) {
                        for rid in v
                            .rpg
                            .eligible_quest_targets(v.esm, route, w.scene.cell_form_id)
                        {
                            if let Some((goal, _)) = target(v, rid, false, false) {
                                return Ok(Some(strip_gate(v, goal).unwrap_or((rid, goal))));
                            }
                        }
                    }
                }
            }
        }
        // The Legion invitation happens on leaving the Tops. The distant barge
        // has no reachable quest marker inside Benny's suite. Take the regular
        // Strip exit, then speak to the emissary the exit script enabled.
        let needs_invitation = match q.edid.as_str() {
            "VMQ02" => v.rpg.quest_stage(id) == 0 && !active(v, id, 1),
            "VMQYesMan01" if to_cove(v, q) => {
                v.esm.find_quest_by_edid("VMQ02").is_some_and(|legion| {
                    v.rpg.quest_stage(legion.form_id) == 0 && !active(v, legion.form_id, 1)
                })
            }
            _ => false,
        };
        if needs_invitation && v.quest_done("VMQTops") {
            if w.scene.is_interior {
                let exit = v
                    .esm
                    .door_portals
                    .iter()
                    .find(|p| p.door_ref_id == 0x12858d)
                    .ok_or("Missing Tops exit portal")?;
                if let Some(i) = w
                    .scene
                    .doors
                    .iter()
                    .position(|d| d.form_id == exit.door_ref_id)
                {
                    return Ok(Some((exit.door_ref_id, Goal::Door(i))));
                }
                let graph = w
                    .radiant
                    .portal_graph
                    .as_ref()
                    .ok_or("Missing interior route graph")?;
                if let (Some(from), Some(to)) = (
                    PortalNode::from_scene(&w.scene, v.esm),
                    PortalNode::from_owner(v.esm, exit.source_owner),
                ) {
                    if let Some(hop) = graph
                        .find_portal_path_nodes(
                            from,
                            to,
                            Some(w.player.foot_pos),
                            Some(Vec3::from_array(exit.source_pos)),
                        )
                        .and_then(|p| p.first().cloned())
                    {
                        if let Some(i) = w
                            .scene
                            .doors
                            .iter()
                            .position(|d| d.form_id == hop.door_ref_id)
                        {
                            return Ok(Some((exit.door_ref_id, Goal::Door(i))));
                        }
                    }
                }
            } else if w.world_edid == "TheStripWorldNew" {
                for messenger in [0x131f78, 0x13a5ff] {
                    if let Some((goal @ Goal::Actor(_), _)) = target(v, messenger, false, false) {
                        return Ok(Some((messenger, goal)));
                    }
                }
            }
        }
        // The testimony completes VMQ01, but the hostage exchange can still
        // be active. Resolve its actual Jessup and Monroe targets before the
        // long walk to Freeside, and let the game issue the outcome reward.
        if q.edid == "VMQTops" && obj.is_some_and(|o| matches!(o.index, 5 | 10)) {
            if let Some(exchange) = v.esm.find_quest_by_edid("VMS20") {
                let pending = exchange
                    .objectives
                    .iter()
                    .find(|o| matches!(o.index, 15 | 70) && active(v, exchange.form_id, o.index));
                if let Some(o) = pending {
                    if o.index == 15 && v.rpg.skill(crate::Skill::Speech) < 45 {
                        return Err(format!(
                            "Insufficient Speech for the hostage release: {}/45, level {} XP {}/{}",
                            v.rpg.skill(crate::Skill::Speech),
                            v.rpg.level,
                            v.rpg.xp,
                            v.rpg.xp_next
                        ));
                    }
                    return Ok(o.target_refs.iter().find_map(|&rid| {
                        target(v, rid, false, false).map(|(goal, _)| (rid, goal))
                    }));
                }
            }
        }
        // Approach the first checkpoint on the road side of Primm's walls.
        // These are named landmarks in the player's data, used only for walking.
        let road =
            if q.edid == "VMQ01" && obj.is_some_and(|o| o.index == 30) && !w.scene.is_interior {
                let legs = self.primm_approach.get_or_insert_with(|| {
                    let mut legs = Vec::new();
                    for edid in ["PrimmNCRTrooper1REF", "PrimmNCRDeputyRef1"] {
                        if let Some(guard) = v
                            .esm
                            .persistent_actors
                            .values()
                            .find(|a| a.edid.eq_ignore_ascii_case(edid))
                        {
                            legs.push((guard.ref_id, Vec3::from_array(guard.home_pos)));
                        }
                    }
                    if let Some(marker) = v.esm.find_map_marker_by_edid_or_name("PrimmMapMarker") {
                        legs.push((marker.form_id, Vec3::from_array(marker.pos)));
                    }
                    legs
                });
                while legs
                    .get(self.primm_leg)
                    .is_some_and(|&(_, p)| dist(w.player.foot_pos, p) < 390.)
                {
                    self.primm_leg += 1;
                }
                legs.get(self.primm_leg)
                    .map(|&(rid, p)| (rid, Goal::Reach(p)))
            } else {
                None
            };
        // After a second visit to the clinic, take the same walk out to the
        // main road that worked on leaving the clinic during the tutorial.
        // Only steer toward that route until clear of the entrance steps.
        if q.edid == "VMS16"
            && active(v, id, 50)
            && v.rpg.completed_objectives.contains(&(id, 45))
            && !self.left_exit
            && !w.scene.is_interior
        {
            if let Some(origin) = self.first_exit {
                let d = dist(origin, w.player.foot_pos);
                if d < 160.0 {
                    self.returning_to_town = true;
                }
                if d > 650.0 && self.returning_to_town {
                    self.returning_to_town = false;
                    self.left_exit = true;
                }
            }
        }
        // Follow the patrol station and highway rest stop before turning
        // east. The landmarks lack EDIDs. Use the authored XMRK refs so the
        // same walk works with localized marker names and map text.
        let highway =
            if q.edid == "VMQ01" && !w.scene.is_interior && obj.is_some_and(|o| o.index == 40) {
                const STOPS: [u32; 3] = [0x0015_3403, 0x0015_1fed, 0x0015_3942];
                let mut next = None;
                while let Some(&reference) = STOPS.get(self.highway_leg) {
                    let marker = v
                        .esm
                        .find_map_marker_by_id(reference)
                        .ok_or_else(|| format!("Missing highway map marker {reference:08X}"))?;
                    // Stay between the patrol station and the dry lake,
                    // then follow the road past the rest stop from the east.
                    let mut position = Vec3::from_array(marker.pos);
                    let west = v
                        .esm
                        .find_map_marker_by_id(STOPS[0])
                        .ok_or("Missing highway origin")?;
                    let east = v
                        .esm
                        .find_map_marker_by_id(0x0014_5d50)
                        .ok_or("Missing dry lake")?;
                    if self.highway_leg < 2 {
                        position.x = west.pos[0] + 0.29 * (east.pos[0] - west.pos[0]);
                    }
                    if dist(w.player.foot_pos, position) < 1200.0 {
                        self.highway_leg += 1;
                    } else {
                        next = Some((reference, Goal::Reach(position)));
                        break;
                    }
                }
                next
            } else {
                None
            };
        // Once the scripted Nipton exit trigger switches the active waypoint
        // to Novac, head east toward Wolfhorn Ranch and around the mountains.
        let east = if q.edid == "VMQ01"
            && !w.scene.is_interior
            && obj.is_some_and(|o| o.index == 40)
            && self.highway_leg >= 3
            && v.rpg.discovered_map_markers.contains(&0x000c_df13)
            && !v.rpg.is_ref_enabled(v.esm, 0x0017_7d36)
        {
            let mut next = None;
            for &rid in [0x0010_c6c8, 0x0010_c6c9, 0x0015_492c]
                .iter()
                .skip(self.novac_leg)
            {
                let point = Vec3::from_array(
                    v.esm
                        .find_map_marker_by_id(rid)
                        .ok_or("Missing marker on route to Novac")?
                        .pos,
                );
                if dist(w.player.foot_pos, point) < 1450. {
                    self.novac_leg += 1;
                } else {
                    next = Some((rid, Goal::Reach(point)));
                    break;
                }
            }
            next
        } else {
            None
        };
        let town_road = if self.returning_to_town {
            v.esm
                .find_quest_by_edid("VCG02")
                .and_then(|q| q.objectives.iter().find(|o| o.index == 70))
                .and_then(|o| o.target_refs.first())
                .and_then(|&rid| target(v, rid, false, false).map(|(goal, _)| (rid, goal)))
        } else {
            None
        };
        let mut landmark = None;
        if !w.scene.is_interior && w.world_edid == "WastelandNV" {
            landmark = match (q.edid.as_str(), obj.map(|o| o.index)) {
                ("VMQ01", Some(45)) => caravan(v, &MOTEL, &mut self.motel_leg, 250.)?,
                ("VMQ01", Some(50)) => caravan(v, &BOULDER, &mut self.boulder_leg, 1550.)?,
                ("VMQTops", Some(10)) => caravan(v, &FREESIDE, &mut self.freeside_leg, 1650.)?,
                _ => None,
            };
        }
        if q.edid == "VMQ01" && w.scene.is_interior && obj.is_some_and(|o| o.index == 45) {
            self.witness_room = w.scene.cell_form_id;
        }
        if q.edid == "VMQ01"
            && w.scene.is_interior
            && self.witness_room == w.scene.cell_form_id
            && obj.is_some_and(|o| o.index == 50)
        {
            // Both Boulder City QSTAs test GetInWorldspace. Step back out of
            // the motel using the entrance we can reach from this interior.
            if let Some(marker) = v.esm.find_map_marker_by_edid_or_name("NovacMapMarker") {
                if let Some((door @ Goal::Door(_), _)) = target(v, marker.form_id, false, false) {
                    landmark = Some((marker.form_id, door));
                }
            }
        }
        if q.edid == "VMQTops" && !w.scene.is_interior && w.world_edid == "FreesideWorld" {
            // The Strip entrance has a greeter. Speak to him before trying
            // the locked gate or walking into the armed exclusion area.
            if w.scene.doors.iter().any(|d| {
                d.form_id == STRIP_GATE && v.rpg.effective_lock(d.form_id, d.lock).is_some()
            }) {
                let greeter = 0x0011_9793;
                landmark = target(v, greeter, false, false).map(|(goal, _)| (greeter, goal));
            }
        }
        // Swank has two low-level Speech checks before meeting Benny. The
        // earned experience can fund the higher check on the intercom.
        if q.edid == "VMQTops"
            && obj.is_some_and(|o| matches!(o.index, 5 | 10))
            && v.rpg.skill(crate::Skill::Speech) < 50
            && w.runtimes
                .iter()
                .any(|a| a.form_id == SWANK && a.is_alive_active() && !a.hostile)
            && !v.rpg.completed_objectives.contains(&(id, 10))
        {
            let persuasion = super::super::variable(v.esm, id, "SwankPersuade")?;
            if v.rpg
                .script_locals
                .get(&persuasion)
                .copied()
                .unwrap_or_default()
                < 2.
            {
                landmark = target(v, SWANK, false, false).map(|(goal, _)| (SWANK, goal));
            }
        }
        // Entering the presidential suite completes QOBJ 20 immediately.
        // Benny's call then takes 15 seconds and requires standing within
        // 250 units of the wall intercom. Let the room's script place it.
        if q.edid == "VMQTops"
            && v.rpg.quest_stage(id) == 20
            && obj.is_some_and(|o| o.index == 20)
            && v.rpg.completed_objectives.contains(&(id, 20))
            && w.scene.is_interior
            && v.esm
                .find_interior_cell("2ETopsPresidentialSuite")
                .is_some_and(|c| Some(c.form_id) == w.scene.cell_form_id)
        {
            let intercom = w
                .scene
                .activators
                .iter()
                .find(|a| a.form_id == SUITE_INTERCOM)
                .map(|a| a.pos)
                .or_else(|| {
                    v.esm
                        .persistent_positions
                        .get(&SUITE_INTERCOM)
                        .copied()
                        .map(Vec3::from_array)
                })
                .ok_or("Missing presidential suite intercom")?;
            let foot = w.player.foot_pos;
            let point = if intercom.sub(foot).length() < 190. {
                foot
            } else {
                intercom
            };
            landmark = Some((SUITE_INTERCOM, Goal::Reach(point)));
        }
        let candidate = landmark
            .or(town_road)
            .or(road)
            .or(highway)
            .or(east)
            .or_else(|| {
                let o = obj?;
                let attack = matches!(
                    (q.edid.as_str(), o.index),
                    ("VMS16b", 10 | 70) | ("VMS16", 70)
                );
                v.rpg
                    .eligible_quest_targets(v.esm, o, w.scene.cell_form_id)
                    .into_iter()
                    .filter_map(|rid| {
                        let loot = matches!(
                            (q.edid.as_str(), o.index),
                            ("VMQ01", 36 | 46) | ("VMQTops", 43) | ("VMQYesMan01", 10 | 15)
                        );
                        target(v, rid, attack, loot).map(|(g, d)| (rid, g, d))
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2))
                    .map(|(rid, g, _)| (rid, g))
            });
        Ok(candidate
            .and_then(|(_, goal)| strip_gate(v, goal))
            .or(candidate))
    }
}

// The Strip's two sets of gates split one WRLD into three walkable blocks.
// The cross-world portal graph deliberately has no self-edges. Select the
// nearest intervening gate by its actual XTEL direction and use the prompt.
fn strip_crossing(from: f32, to: f32, gate: f32, arrival: f32) -> bool {
    let boundary = (gate + arrival) * 0.5;
    if arrival < gate {
        from > boundary && to < boundary
    } else {
        arrival > gate && from < boundary && to > boundary
    }
}

fn strip_gate(v: &View<'_>, goal: Goal) -> Option<(u32, Goal)> {
    use openbryo_world::scene::DoorCellTarget;
    let w = v.world?;
    if w.scene.is_interior || w.world_edid != "TheStripWorldNew" {
        return None;
    }
    let to = match goal {
        Goal::Door(i) => w.scene.doors.get(i)?.pos,
        Goal::Actor(i) => w.runtimes.get(i)?.pos,
        Goal::Reach(pos) => pos,
        _ => return None,
    };
    let foot = w.player.foot_pos;
    w.scene
        .doors
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            let Some(DoorCellTarget::Exterior { world_edid, .. }) = &d.dest_target else {
                return false;
            };
            world_edid == &w.world_edid
                && strip_crossing(foot.y, to.y, d.pos.y, d.dest_pos.y)
                && v.rpg.is_ref_enabled(v.esm, d.form_id)
        })
        .min_by(|(_, a), (_, b)| {
            (a.pos.y - foot.y)
                .abs()
                .total_cmp(&(b.pos.y - foot.y).abs())
        })
        .map(|(i, d)| (d.form_id, Goal::Door(i)))
}

#[cfg(test)]
pub(super) fn check_strip_gates(esm: &crate::EsmIndex) {
    for &(marker, _, _) in COVE_ROAD {
        assert!(
            esm.find_map_marker_by_id(marker).is_some(),
            "missing road marker {marker:08x}"
        );
    }
    let ferryman = &esm.persistent_actors[&FERRYMAN];
    let in_fort = |pos| in_fort_region(esm, false, "WastelandNV", pos);
    let landing = esm.persistent_positions[&0x129539];
    assert!(in_fort(landing));
    assert!(in_fort(esm.persistent_positions[&0x14113b]));
    assert!(in_fort(
        esm.find_map_marker_by_id(super::takeover::FORT)
            .unwrap()
            .pos
    ));
    assert!(!in_fort(ferryman.home_pos));
    // The Legion's return from the Fort toward Nellis must end at Freeside.
    assert!(!in_fort(esm.find_map_marker_by_id(0x13a66a).unwrap().pos));
    assert!(!in_fort_region(esm, true, "WastelandNV", landing));
    assert!(!in_fort_region(esm, false, "Lucky38World", landing));
    assert!(!in_fort_region(esm, false, "", landing));
    let crossing = esm.find_quest_by_edid("vCCmovetothefort").unwrap();
    let db = esm.dialogue();
    for reply in [0x133030, 0x13a675] {
        let info = db.infos.iter().find(|i| i.form_id == reply).unwrap();
        assert_eq!(info.speaker_id, Some(ferryman.base_id));
        assert!(info
            .result_scripts
            .iter()
            .chain(&info.end_scripts)
            .any(|s| s.refs.contains(&crossing.form_id)));
    }
    let strip = PortalNode::Worldspace(esm.find_world("TheStripWorldNew").unwrap().form_id);
    let door = |id| {
        esm.door_portals
            .iter()
            .find(|d| d.door_ref_id == id)
            .unwrap()
    };
    let entry = door(STRIP_GATE).dest_pos[1];
    let casino = door(0x0013_bad9).source_pos[1];
    let embassy = door(0x0013_bb0e).source_pos[1];
    for (from, to) in [(entry, casino), (casino, embassy)] {
        let gates: Vec<_> = esm
            .door_portals
            .iter()
            .filter(|d| {
                PortalNode::from_owner(esm, d.source_owner) == Some(strip)
                    && esm
                        .door_owners
                        .get(&d.dest_door_ref_id)
                        .and_then(|&o| PortalNode::from_owner(esm, o))
                        == Some(strip)
                    && strip_crossing(from, to, d.source_pos[1], d.dest_pos[1])
            })
            .collect();
        assert_eq!(gates.len(), 1);
        let gate = gates[0];
        let reverse = door(gate.dest_door_ref_id);
        assert!(strip_crossing(
            to,
            from,
            reverse.source_pos[1],
            reverse.dest_pos[1]
        ));
        assert!(!strip_crossing(
            gate.dest_pos[1],
            to,
            gate.source_pos[1],
            gate.dest_pos[1]
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_office_doors_do_not_depend_on_record_order() {
        let upper = Vec3::new(5664., 4192., 11648.);
        let lower = Vec3::new(5664., 4192., 11264.);
        let lobby = Vec3::new(3744., 3808., 11648.);
        let basement = Vec3::new(lobby.x, lobby.y, lower.z);
        assert!(door_distance(lobby, upper, true) < door_distance(lobby, lower, true));
        assert!(door_distance(basement, lower, true) < door_distance(basement, upper, true));
        assert_eq!(
            door_distance(lobby, lower, false),
            door_distance(lobby, upper, false)
        );
    }

    #[test]
    fn strip_gate_is_directional_and_stops_after_the_crossing() {
        assert!(strip_crossing(8., 1., 5., 4.));
        assert!(!strip_crossing(8., 1., 4., 5.));
        assert!(!strip_crossing(4., 1., 5., 4.));
        assert!(!strip_crossing(8., 6., 5., 4.));
        assert!(strip_crossing(1., 8., 4., 5.));
        assert!(!strip_crossing(1., 8., 5., 4.));
    }
}
