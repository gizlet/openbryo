//! The casino's XTEL records describe the physical paths, but activation
//! opens a scripted floor selector. Its row numbers vary by source floor.
use super::{active, lucky38, republic::omertas, row, walk::Walk, Goal, InputFrame, Vec3, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

mod office;
pub(super) use office::Office;

const STORY: u32 = 0x110a63;
const KEY: u32 = 0x11c54a;
const BASE: u32 = 0x10ddbc;
const MENU: u32 = 0x10ddbd;
const MAIN: u32 = 0x10cc8f;
const LOWER: u32 = 0x10d629;
const SUITES: u32 = 0x10da71;
const ZOARA: u32 = 0x10dafa;
const NERO: u32 = 0x11c230;
const LIFTS: [(u32, u32); 4] = [
    (0x10d6ac, MAIN),
    (0x10d6ae, MAIN),
    (0x10ddb4, SUITES),
    (0x10da76, LOWER),
];

// The desk is a floor above the entrance. The outgoing NAVM edge cuts
// through the wall next to the upstairs bedroom door. Record the successful
// approach and steer back through the same doorway and staircase once.
#[derive(Default)]
pub(super) struct SuiteWalk(Walk);

impl SuiteWalk {
    pub(super) fn return_steps(&mut self, v: &View<'_>, rid: u32, goal: Goal) -> Option<Vec<Vec3>> {
        let w = v.world?;
        if w.scene.cell_form_id != Some(SUITES) {
            self.0.clear();
            return None;
        }
        if rid == omertas::DESK && matches!(goal, Goal::Container(_)) && omertas::at_desk(v) {
            self.0.record(w.player.foot_pos);
        } else if owner(v, goal) == Some(rid)
            && active(v, STORY, 30)
            && v.rpg.has_note(v.esm, omertas::LEDGER)
        {
            return self.0.take_near(w.player.foot_pos, 48.);
        }
        None
    }
}

// The path from Cachino clips the jamb on the east side of Zoara's door.
// Aim at its own prompt. Upstairs, enter Nero's office before the meeting
// locks it. Keep the same key and lock checks as for an incidental door.
pub(super) fn meeting_gate(v: &View<'_>, ready: u8) -> Option<(u32, Goal)> {
    let w = v.world?;
    let foot = w.player.foot_pos;
    if w.scene.cell_form_id != Some(MAIN) || !active(v, STORY, 66) {
        return None;
    }
    w.scene.swing_doors.iter().enumerate().find_map(|(i, d)| {
        let id = d.refr_form_id;
        let outside = match id {
            ZOARA => foot.y > d.pos.y,
            NERO => ready == 2 && foot.x < d.pos.x,
            _ => return None,
        };
        (outside
            && (foot.z - d.pos.z).abs() < 48.
            && !d.is_open
            && v.rpg.is_ref_enabled(v.esm, id)
            && v.rpg.effective_lock(id, d.lock).is_none_or(|lock| {
                lock.key_form_id
                    .is_some_and(|key| v.rpg.item_count(key) > 0)
            }))
        .then_some((id, Goal::SwingDoor(i)))
    })
}

// Sal's release sends us down this staircase on the way to the lift.
// Keep only the actual descent, including its turn on the middle landing.
// The next trip to the main floor enters through a different portal.
#[derive(Default)]
pub(super) struct OfficeWalk {
    trail: Walk,
    upstairs: bool,
    landed: bool,
    approach: Option<Walk>,
    entered: bool,
}

impl OfficeWalk {
    fn descend(&mut self, foot: Vec3, door: Vec3, open: bool) {
        self.upstairs |= foot.z > door.z + 2. * openbryo_world::physics::PLAYER_STAND_HEIGHT;
        if !self.upstairs || self.landed {
            return;
        }
        self.trail.record(foot);
        self.landed = open && (foot.z - door.z).abs() < 32. && foot.y > door.y + 64.;
    }

    // After the meeting the nearest NAVM edge heads into the upper rail.
    // Remember only the accepted climb from Zoara to the office threshold.
    // End the trail there so neither seating nor combat becomes a waypoint.
    fn climb(&mut self, foot: Vec3, office: Vec3, open: bool) {
        if self.entered {
            return;
        }
        if let Some(trail) = self.approach.as_mut() {
            trail.record(foot);
            self.entered = open
                && foot.x >= office.x
                && (foot.y - office.y).abs() < 96.
                && (foot.z - office.z).abs() < 32.;
        }
    }

    pub(super) fn return_steps(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        goal: Goal,
    ) -> Option<Vec<Vec3>> {
        let w = v.world?;
        if w.scene.cell_form_id != Some(MAIN) {
            return None;
        }
        let door = w
            .scene
            .swing_doors
            .iter()
            .find(|d| d.refr_form_id == ZOARA)?;
        let foot = w.player.foot_pos;
        if !self.landed && active(v, STORY, 55) && owner(v, goal).is_some() {
            self.descend(foot, door.pos, door.is_open);
        }
        let office = w
            .scene
            .swing_doors
            .iter()
            .find(|d| d.refr_form_id == NERO)?;
        if active(v, STORY, 66) {
            let mut ascent = None;
            if self.landed && door.is_open && matches!(goal, Goal::Reach(_) | Goal::Furniture(_)) {
                ascent = self.trail.take_at_landing(foot);
                if ascent.is_some() {
                    self.approach = Some(Walk::default());
                }
            }
            self.climb(foot, office.pos, office.is_open);
            return ascent;
        }
        let Goal::Door(i) = goal else { return None };
        let report = match q.edid.as_str() {
            "VMQ05" => 35,
            "VMQHouse4" => 52,
            _ => return None,
        };
        if self.entered
            && office.is_open
            && active(v, q.form_id, report)
            && matches!(w.scene.doors.get(i)?.form_id, 0x11a987 | 0x10ec63)
            && v.rpg.quest_stage(STORY) == 50
            && v.rpg.completed_objectives.contains(&(STORY, 66))
        {
            return self.approach.as_mut()?.take_at_landing(foot);
        }
        None
    }
}

#[test]
fn the_office_stairs_end_at_the_first_open_lower_landing() {
    let mut stairs = OfficeWalk::default();
    let door = Vec3::new(0., 0., 0.);
    let lobby = Vec3::new(32., 74., 0.);
    let top = Vec3::new(0., 0., 320.);
    let turn = Vec3::new(40., -100., 152.);
    stairs.descend(lobby, door, true);
    assert!(!stairs.landed);
    stairs.descend(top, door, false);
    stairs.descend(turn, door, false);
    stairs.descend(door, door, false);
    assert!(!stairs.landed);
    stairs.descend(lobby, door, true);
    stairs.descend(Vec3::new(300., 900., 0.), door, true);
    assert!(stairs.landed);
    assert!(stairs.trail.take_at_landing(top).is_none());
    assert_eq!(
        stairs.trail.take_at_landing(lobby).unwrap(),
        [top, turn, door, lobby]
    );
    assert!(stairs.trail.take_at_landing(lobby).is_none());
}

#[test]
fn the_meeting_exit_uses_only_the_walk_to_the_open_threshold() {
    let mut stairs = OfficeWalk {
        approach: Some(Walk::default()),
        ..Default::default()
    };
    let door = Vec3::new(1000., 600., 320.);
    let lower = Vec3::new(1020., 600., 0.);
    let corner = Vec3::new(800., 580., 320.);
    let entry = Vec3::new(1010., 620., 320.);
    stairs.climb(lower, door, true);
    stairs.climb(corner, door, false);
    assert!(!stairs.entered);
    stairs.climb(entry, door, true);
    assert!(stairs.entered);
    stairs.climb(Vec3::new(1100., 220., 320.), door, true);
    let trail = stairs.approach.as_mut().unwrap();
    assert!(trail.take_at_landing(lower).is_none());
    assert_eq!(
        trail.take_at_landing(entry).unwrap(),
        [lower, corner, entry]
    );
    assert!(trail.take_at_landing(entry).is_none());
}

pub(super) fn lift_door(id: u32) -> bool {
    LIFTS.iter().any(|&(rid, _)| rid == id)
}

// The final target may be an actor on another floor. Remember the actual
// lift for its menu and retry budget. Other portals keep the normal QSTA.
pub(super) fn owner(v: &View<'_>, goal: Goal) -> Option<u32> {
    let Goal::Door(i) = goal else { return None };
    let w = v.world?;
    let id = w.scene.doors.get(i)?.form_id;
    lift_door(id).then_some(id)
}

fn floor(source: u32, has_key: bool, ledger: bool, live: impl Fn(i32) -> bool) -> Option<usize> {
    // Troike's original lead stays active while Sal's release is pending.
    let step = [20, 66, 62, 57, 55, 51, 32, 31, 30]
        .into_iter()
        .find(|&i| live(i))?;
    match step {
        20 if source != SUITES && has_key && !ledger => Some(4),
        30 | 31 | 51 | 62 | 66 if source != MAIN => Some(2),
        32 | 55 | 57 if source != LOWER => Some(1),
        _ => None,
    }
}

pub(super) fn prompt(
    v: &View<'_>,
    q: &QuestRecord,
    rid: u32,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let Some(&(_, source)) = LIFTS
        .iter()
        .find(|&&(id, cell)| id == rid && w.scene.cell_form_id == Some(cell))
    else {
        return Ok(None);
    };
    if !(lucky38::investigating(v, q.form_id) || (q.edid == "VMQ05" && active(v, q.form_id, 30)))
        || v.rpg.failed_quests.contains(&STORY)
        || v.rpg.stopped_quests.contains(&STORY)
        || v.esm.door_bases.get(&rid) != Some(&BASE)
        || !w.scene.doors.iter().any(|door| door.form_id == rid)
        || !v.rpg.is_ref_enabled(v.esm, rid)
    {
        return Ok(None);
    }
    let record = v
        .esm
        .messages
        .get(&MENU)
        .ok_or("Missing Gomorrah lift menu")?;
    if !m.matches_record(record) {
        return Ok(None);
    }
    let index = floor(
        source,
        v.rpg.item_count(KEY) > 0,
        v.rpg.has_note(v.esm, omertas::LEDGER),
        |i| active(v, STORY, i),
    )
    .ok_or_else(|| format!("No live investigation destination from Gomorrah lift {rid:08X}"))?;
    let choice = lucky38::offered_floor(m, &record.buttons, index).ok_or_else(|| {
        format!(
            "Gomorrah floor {index} unavailable, offered {:?}",
            m.button_indices
        )
    })?;
    if choice == m.selected {
        println!("[route] Gomorrah lift={rid:08X} message={MENU:08X} floor={index} row={choice}");
    }
    Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)))
}

#[test]
fn floor_needs_the_right_story_step_and_inventory() {
    assert_eq!(floor(MAIN, true, false, |i| i == 20), Some(4));
    assert_eq!(floor(MAIN, false, false, |i| i == 20), None);
    assert_eq!(floor(MAIN, true, true, |i| i == 20), None);
    assert_eq!(floor(SUITES, true, true, |i| i == 30), Some(2));
    assert_eq!(floor(MAIN, true, true, |i| i == 32), Some(1));
    assert_eq!(floor(LOWER, true, true, |i| matches!(i, 32 | 51)), Some(2));
    assert_eq!(floor(MAIN, true, true, |i| matches!(i, 32 | 51)), None);
    assert_eq!(floor(MAIN, true, true, |i| i == 55), Some(1));
    assert_eq!(floor(LOWER, true, true, |i| i == 57), None);
    assert_eq!(floor(LOWER, true, true, |i| i == 62), Some(2));
    assert_eq!(floor(SUITES, true, true, |_| false), None);
    assert!(!lift_door(0x10ecd7)); // Ordinary stairs between the same two floors.
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let script = esm.resolve_object_script(BASE).unwrap();
    let refs = &esm.scripts[&script].refs;
    assert!(refs.contains(&MENU));
    for (floor, marker, cell, name) in [
        (1, 0x10ddbe, LOWER, "Gomorrah00"),
        (2, 0x10ddbf, MAIN, "Gomorrah01"),
        (4, 0x10ddc1, SUITES, "Gomorrah03"),
    ] {
        assert_eq!(esm.find_interior_cell(name).unwrap().form_id, cell);
        assert!(refs.contains(&marker));
        assert!(esm.persistent_positions.contains_key(&marker));
        assert!(!esm.messages[&MENU].buttons[floor].trim().is_empty());
    }
}
