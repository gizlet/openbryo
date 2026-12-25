//! Follow the Lucky 38 control-room assignment only for the route that asked
//! for it. Every door, terminal, filtered command and confirmation remains live.
use super::lucky38::CASINO_LIFT;
use super::{
    active, dist, lucky38, row, target, walk::Walk, AppOverlay, Goal, InputFrame, Pilot, Vec3, View,
};
use openbryo_formats::esm::QuestRecord;
use openbryo_formats::factions::{PLAYER_FACTION_ID, REACTION_ALLY, REACTION_FRIEND};
use openbryo_gfx::sdl::{CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B};
use openbryo_world::script::get_quest_var;

const CASINO: u32 = 0x10d512;
const CONTROL: u32 = 0x10f23b;
const WALL: u32 = 0x14b0a7;
const WALL_DOOR: u32 = 0x116657;
const SECURITY: u32 = 0x15f8c9;
const SECURITY_PAGE: u32 = 0x15f8c7;
const SECURITY_FACTION: u32 = 0x1267ab;
const TIMER: u32 = 0x17a66d;
const INNER: u32 = 0x15d879;
const INNER_LIFT: u32 = 0x14b266;
const PANEL: u32 = 0x14b271;
const BACK: u32 = 0x166664;
const INNER_MENU: u32 = 0x14b260;
const CASINO_EXIT: u32 = 0x112078;
pub(super) const FORT: u32 = 0xcdf0d;
const HOUSE_STATE: u32 = 0x136fce;
const OVERRIDE_SCIENCE: u8 = 85;
const UNSEAL: u32 = 0x15c1a5;
const DISCONNECT: u32 = 0x15c1bc;

fn assignment(edid: &str) -> Option<i32> {
    match edid {
        "VMQYesMan01" => Some(50),
        "VMQ02" => Some(10),
        "VMQ05" => Some(40),
        _ => None,
    }
}

pub(super) fn prepare(v: &View<'_>, q: &QuestRecord) -> bool {
    assignment(&q.edid).is_some_and(|task| active(v, q.form_id, task))
        && (q.edid == "VMQ05" || v.rpg.completed_objectives.contains(&(0x129d14, 7)))
}

// A keycard is an alternative to playing the terminal word games. Even
// with the skill to attempt both, the player must still solve each lock.
fn can_attempt(science: u8, live: impl Fn(i32) -> bool) -> bool {
    science >= OVERRIDE_SCIENCE && live(40) && live(42)
}

pub(super) fn ncr_access(v: &View<'_>, q: &QuestRecord) -> bool {
    v.rpg.quest_stage(q.form_id) == 40
        && !v.rpg.failed_quests.contains(&q.form_id)
        && !v.rpg.stopped_quests.contains(&q.form_id)
        && can_attempt(v.rpg.skill(crate::Skill::Science), |step| {
            active(v, q.form_id, step)
        })
}

#[test]
fn the_keycard_remains_available_without_the_live_science_route() {
    let route = |skill, steps: &[i32]| can_attempt(skill, |step| steps.contains(&step));
    assert!(route(100, &[40, 42]));
    assert!(route(85, &[40, 42]));
    assert!(!route(84, &[40, 42]));
    assert!(!route(100, &[42, 45]));
    assert!(!route(100, &[40]));
}

fn stood_down(v: &View<'_>) -> bool {
    matches!(
        v.rpg
            .faction_runtime
            .reaction(Some(v.esm), SECURITY_FACTION, PLAYER_FACTION_ID),
        REACTION_ALLY | REACTION_FRIEND
    )
}

// Move directly to the alarm controls when the player meets the Science
// requirement. Guard robots can engage immediately on entering the tower.
pub(super) fn run_to_controls(v: &View<'_>, q: &QuestRecord) -> bool {
    let Some(w) = v.world else { return false };
    if !prepare(v, q) || v.rpg.skill(crate::Skill::Science) < OVERRIDE_SCIENCE {
        return false;
    }
    if w.scene.cell_form_id == Some(CONTROL) {
        return true;
    }
    if w.scene.cell_form_id == Some(CASINO) {
        return q.edid == "VMQ02" && active(v, q.form_id, 10);
    }
    !w.scene.is_interior
        && w.world_edid == "Lucky38World"
        && !stood_down(v)
        && w.scene
            .terminals
            .iter()
            .any(|t| t.form_id == SECURITY && t.base_id == SECURITY_PAGE)
        && v.rpg.is_ref_enabled(v.esm, SECURITY)
}

fn seeking_override(v: &View<'_>, q: &QuestRecord) -> bool {
    let Some(w) = v.world else { return false };
    !w.scene.is_interior
        && w.world_edid == "Lucky38World"
        && prepare(v, q)
        && v.rpg.skill(crate::Skill::Science) >= OVERRIDE_SCIENCE
        && !stood_down(v)
        && w.scene
            .swing_doors
            .iter()
            .any(|d| d.refr_form_id == WALL_DOOR && d.is_open)
        && w.scene
            .terminals
            .iter()
            .any(|t| t.form_id == SECURITY && t.base_id == SECURITY_PAGE)
        && v.rpg.is_ref_enabled(v.esm, SECURITY)
}

fn requested(v: &View<'_>, q: &QuestRecord, objective: i32) -> bool {
    assignment(&q.edid) == Some(objective) && active(v, q.form_id, objective)
}

pub(super) fn goal(
    walk: &mut PenthouseWalk,
    v: &View<'_>,
    q: &QuestRecord,
    objective: i32,
) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let Some(task) = assignment(&q.edid) else {
        return Ok(None);
    };
    let finished = v.rpg.completed_objectives.contains(&(q.form_id, task))
        && v.rpg.get_global(v.esm, HOUSE_STATE) > 0.;
    // A previous visit with the chip can already have completed 36. In
    // that case the robot's takeover conversation still requires a return,
    // even though displaying 36 again does not undo its completion.
    let handoff = q.edid == "VMQYesMan01"
        && finished
        && v.rpg.completed_objectives.contains(&(q.form_id, 36))
        && !v.rpg.displayed_objectives.contains(&(q.form_id, 60))
        && !v.rpg.displayed_objectives.contains(&(q.form_id, 70))
        && v.rpg.item_count(0x1164fb) > 0
        && get_quest_var(v.esm, v.rpg, q.form_id, "YesManL38") == Some(0.);
    let report = handoff
        || (matches!(
            (q.edid.as_str(), objective),
            ("VMQ02", 15) | ("VMQ05", 45) | ("VMQYesMan01", 36)
        ) && active(v, q.form_id, objective));
    let meeting = q.edid == "VMQYesMan01"
        && finished
        && active(v, q.form_id, 60)
        && get_quest_var(v.esm, v.rpg, q.form_id, "YesManL38") == Some(1.);
    let rid = if meeting && w.scene.cell_form_id == Some(CASINO) {
        return lucky38::elevator(v, lucky38::Floor::Penthouse);
    } else if w.scene.cell_form_id == Some(CONTROL) && finished {
        BACK
    } else if finished && report && !w.scene.is_interior && w.world_edid == "Lucky38World" {
        return lucky38::elevator(v, lucky38::Floor::Casino);
    } else if finished && report && w.scene.cell_form_id == Some(CASINO) {
        CASINO_EXIT
    } else if handoff {
        return Ok(target(v, 0x1164fa, false, false).map(|(goal, _)| (0x1164fa, goal)));
    } else if !requested(v, q, objective) {
        return Ok(None);
    } else if w.scene.cell_form_id == Some(CASINO) {
        // The player operates the door directly after the entrance dialogue
        // changes or Caesar sends them here. Otherwise Victor runs the lift.
        if matches!(v.stage("VDialogueLucky38Entrance"), 10 | 15)
            || v.rpg.completed_stages.contains(&(0x129d14, 10))
        {
            CASINO_LIFT
        } else {
            return lucky38::elevator(v, lucky38::Floor::Penthouse);
        }
    } else if w.scene.cell_form_id == Some(CONTROL) {
        // Wait off the terminal while the chamber animation's quest runs.
        // The usual stationary watchdog still bounds a stalled script.
        if get_quest_var(v.esm, v.rpg, TIMER, "open") == Some(0.)
            && v.rpg
                .quests
                .iter()
                .any(|quest| quest.quest_id == TIMER && !quest.completed)
            && !v.rpg.stopped_quests.contains(&TIMER)
        {
            return Ok(Some((TIMER, Goal::Reach(w.player.foot_pos))));
        }
        PANEL
    } else if !w.scene.is_interior && w.world_edid == "Lucky38World" {
        if seeking_override(v, q) {
            let wall = w
                .scene
                .swing_doors
                .iter()
                .find(|d| d.refr_form_id == WALL_DOOR)
                .ok_or("Missing opened penthouse wall")?;
            let panel = w
                .scene
                .terminals
                .iter()
                .find(|t| t.form_id == SECURITY)
                .ok_or("Missing penthouse security panel")?;
            if let Some(bend) = walk.corridor(wall.pos, panel.pos, w.player.foot_pos) {
                return Ok(Some((SECURITY, Goal::Reach(bend))));
            }
            SECURITY
        } else if v.rpg.unlocked_refs.contains(&INNER_LIFT) {
            INNER_LIFT
        } else if w
            .scene
            .swing_doors
            .iter()
            .any(|d| d.refr_form_id == WALL_DOOR && d.is_open)
        {
            INNER
        } else {
            WALL
        }
    } else {
        return Ok(None);
    };
    let (goal, _) =
        target(v, rid, false, false).ok_or_else(|| format!("No Lucky 38 route to {rid:08X}"))?;
    Ok(Some((rid, goal)))
}

// The direct bearing to the casino lift goes through the private shaft.
// Keep the approach across the control room visit, then retrace it only
// after the real return ride puts us back beside the private lift.
#[derive(Default)]
pub(super) struct PenthouseWalk {
    trail: Walk,
    return_quest: Option<u32>,
    corridor_leg: usize,
}

pub(super) fn security_bend(rid: u32) -> bool {
    rid == SECURITY
}

impl PenthouseWalk {
    // The nearest navmesh belongs to the floor above the wall switch. Face
    // the open passage on this floor and cross it before turning toward the
    // steps. The terminal still needs a real reticle hit and the Science check.
    fn corridor(&mut self, wall: Vec3, panel: Vec3, foot: Vec3) -> Option<Vec3> {
        let bends = [
            (wall.x - 40., wall.y - 72.),
            (wall.x - 40., wall.y + 110.),
            (panel.x - 12., panel.y - 382.),
            (panel.x - 34., panel.y - 198.),
        ];
        while let Some(&(x, y)) = bends.get(self.corridor_leg) {
            let next = Vec3::new(x, y, foot.z);
            if foot.y < y + 32. && dist(foot, next) > 32. {
                return Some(next);
            }
            self.corridor_leg += 1;
        }
        None
    }

    pub(super) fn return_steps(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        rid: u32,
        goal: Goal,
    ) -> Option<Vec<Vec3>> {
        let w = v.world?;
        let task = assignment(&q.edid)?;
        if w.scene.cell_form_id == Some(CONTROL) {
            if rid == BACK
                && v.rpg.completed_objectives.contains(&(q.form_id, task))
                && v.rpg.get_global(v.esm, HOUSE_STATE) > 0.
            {
                self.return_quest = Some(q.form_id);
            }
            return None;
        }
        if w.scene.is_interior || w.world_edid != "Lucky38World" {
            self.trail.clear();
            self.corridor_leg = 0;
            self.return_quest = None;
            return None;
        }
        let foot = w.player.foot_pos;
        if requested(v, q, task) && matches!(rid, WALL | SECURITY | INNER | INNER_LIFT) {
            self.trail.record(foot);
        } else if self.return_quest == Some(q.form_id)
            && lucky38::lift_door(rid)
            && matches!(goal, Goal::SwingDoor(_))
        {
            self.return_quest = None;
            return self.trail.take_at_landing(foot);
        }
        None
    }
}

fn commands(rid: u32) -> Option<(u32, &'static [u32])> {
    match rid {
        WALL => Some((0x14b08e, &[0x164b0e])),
        INNER => Some((0x15d878, &[0x164b0f])),
        PANEL => Some((0x14b270, &[DISCONNECT, UNSEAL])),
        _ => None,
    }
}

impl Pilot {
    pub(super) fn control_room_input(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
    ) -> Result<Option<InputFrame>, String> {
        let Some((id, objective, rid)) = self.goal else {
            return Ok(None);
        };
        if let AppOverlay::MessageBox(m) = v.overlay {
            let Some(w) = v.world else { return Ok(None) };
            let floor = match rid {
                INNER_LIFT
                    if id == q.form_id
                        && requested(v, q, objective)
                        && w.world_edid == "Lucky38World"
                        && !w.scene.is_interior =>
                {
                    2
                }
                BACK if id == q.form_id
                    && w.scene.cell_form_id == Some(CONTROL)
                    && v.rpg.get_global(v.esm, HOUSE_STATE) > 0. =>
                {
                    1
                }
                _ => return Ok(None),
            };
            let menu = v
                .esm
                .messages
                .get(&INNER_MENU)
                .ok_or("Missing private lift menu")?;
            if !m.matches_record(menu) {
                return Ok(None);
            }
            let selected = lucky38::offered_floor(m, &menu.buttons, floor)
                .ok_or_else(|| format!("Private lift {rid:08X} did not offer floor {floor}"))?;
            if m.selected == selected {
                println!("[route] private lift={rid:08X} floor={floor} row={selected}");
            }
            return Ok(Some(row(m.selected, selected, CONTROLLER_BUTTON_A)));
        }
        if rid == SECURITY && id == q.form_id {
            if let AppOverlay::Terminal(term) = v.overlay {
                if term.terminal_ref_id != SECURITY
                    || term.terminal_base_id != SECURITY_PAGE
                    || term.menu_id != SECURITY_PAGE
                    || !term.unlocked
                {
                    return Err("Unexpected penthouse security terminal".into());
                }
                if stood_down(v) || !requested(v, q, objective) {
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
                }
                let entry = term
                    .entry_indices
                    .iter()
                    .position(|&index| {
                        v.esm.terminals[&SECURITY_PAGE]
                            .items
                            .get(index)
                            .is_some_and(|m| {
                                m.result_refs.contains(&SECURITY_FACTION)
                                    && m.result_refs.contains(&PLAYER_FACTION_ID)
                                    && openbryo_world::script::scda_calls_function(
                                        &m.result_script,
                                        openbryo_world::script::FN_SET_ALLY,
                                    )
                            })
                    })
                    .ok_or("No visible security override")?;
                if term.selected_entry == entry {
                    let key = (rid, SECURITY_PAGE, term.entry_indices[entry]);
                    if self.last_terminal == Some(key) {
                        return Err("Security override failed".into());
                    }
                    self.last_terminal = Some(key);
                    println!("[route] Lucky 38 security override row={entry}");
                }
                return Ok(Some(row(term.selected_entry, entry, CONTROLLER_BUTTON_A)));
            }
        }
        let Some((root, allowed)) = commands(rid) else {
            return Ok(None);
        };
        if matches!(v.overlay, AppOverlay::MessageBox(_))
            && self
                .last_terminal
                .is_some_and(|(owner, menu, _)| owner == rid && menu == root)
        {
            self.last_terminal = None;
        }
        let AppOverlay::Terminal(term) = v.overlay else {
            return Ok(None);
        };
        if id != q.form_id || term.terminal_ref_id != rid || term.terminal_base_id != root {
            return Ok(None);
        }
        // Back out of the confirmation and its parent even if the result
        // has already completed the objective or changed the list of rows.
        if self
            .last_terminal
            .is_some_and(|(owner, menu, _)| owner == rid && allowed.contains(&menu))
            || !requested(v, q, objective)
        {
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
        }
        if !term.unlocked {
            return super::weather::play_words(term).map(Some);
        }
        let page = v
            .esm
            .terminals
            .get(&term.menu_id)
            .ok_or("Missing terminal page")?;
        let visible = |i: usize| {
            let item = page.items.get(*term.entry_indices.get(i)?)?;
            (term.entries.get(i)?.0 == item.label.trim()).then_some(item)
        };
        let selected = if term.menu_id == root {
            allowed.iter().find_map(|&child| {
                (0..term.entries.len())
                    .find(|&i| visible(i).is_some_and(|m| m.sub_menu_id == Some(child)))
            })
        } else if allowed.contains(&term.menu_id)
            && term.menu_stack.last().is_some_and(|&(id, _)| id == root)
            && page.items.len() == 1
            && visible(0).is_some_and(|m| !m.result_script.is_empty())
        {
            Some(0)
        } else {
            None
        }
        .ok_or_else(|| {
            format!(
                "No offered control-room command at {rid:08X}/{:08X}",
                term.menu_id
            )
        })?;
        let key = (rid, term.menu_id, term.entry_indices[selected]);
        if self.last_terminal == Some(key) {
            return Err(format!("Lucky 38 terminal did not respond {key:X?}"));
        }
        if term.selected_entry == selected {
            self.last_terminal = Some(key);
            println!(
                "[route] Lucky 38 terminal {rid:08X} page={:08X} row={selected}",
                term.menu_id
            );
        }
        Ok(Some(row(
            term.selected_entry,
            selected,
            CONTROLLER_BUTTON_A,
        )))
    }
}

#[test]
fn an_open_penthouse_passage_keeps_the_approach_on_the_current_floor() {
    let wall = Vec3::new(100., 200., 40.);
    let panel = Vec3::new(-584., 1630., 146.);
    let mut walk = PenthouseWalk::default();
    let mut foot = Vec3::new(-82., 45., 0.);
    for (x, y) in [(60., 128.), (60., 310.), (-596., 1248.), (-618., 1432.)] {
        let next = walk.corridor(wall, panel, foot).unwrap();
        assert_eq!(next, Vec3::new(x, y, foot.z));
        foot = next;
    }
    assert!(walk.corridor(wall, panel, foot).is_none());
    assert!(PenthouseWalk::default()
        .corridor(wall, panel, panel)
        .is_none());
    assert!(security_bend(SECURITY) && !security_bend(INNER));
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for (name, rid) in [
        ("VMQYesMan01", PANEL),
        ("VMQ05", INNER_LIFT),
        ("VMQ02", WALL),
    ] {
        let q = esm.find_quest_by_edid(name).unwrap();
        assert!(q
            .objectives
            .iter()
            .any(|o| Some(o.index) == assignment(name) && o.target_refs.contains(&rid)));
    }
    for terminal in [0x14b08e, 0x15d878] {
        assert_eq!(esm.terminals[&terminal].required_science(), 75);
        assert_eq!(esm.resolve_object_script(terminal), Some(0x1746c1));
    }
    let ncr = esm.find_quest_by_edid("VMQ05").unwrap();
    assert!(ncr
        .objectives
        .iter()
        .any(|o| o.index == 42 && o.target_refs.contains(&0x116a56)));
    assert!(esm.terminals[&SECURITY_PAGE].items.iter().any(|m| {
        m.conditions.iter().any(|c| {
            c.func_id == openbryo_formats::esm::CTDA_GET_ACTOR_VALUE
                && c.param1 == crate::Skill::Science.av_index()
                && c.comp_val == f32::from(OVERRIDE_SCIENCE)
        }) && m.result_refs.contains(&SECURITY_FACTION)
            && m.result_refs.contains(&PLAYER_FACTION_ID)
    }));
    let db = esm.dialogue();
    let handoff = db.infos.iter().find(|i| i.form_id == 0x158270).unwrap();
    assert!(db
        .infos
        .iter()
        .any(|i| i.form_id == 0x15826b && i.linked_topics.contains(&handoff.dial_id)));
    assert!(super::super::variable(esm, 0x157321, "YesManL38").is_ok());
    assert!(esm.find_map_marker_by_id(FORT).is_some());
    assert_eq!(esm.messages[&INNER_MENU].buttons.len(), 3);
    for base in [0x14b265, 0x166663] {
        let script = esm.resolve_object_script(base).unwrap();
        assert!(esm.scripts[&script].refs.contains(&INNER_MENU));
        assert!(!crate::autoplay::nav::can_open_on_path(esm, base, false));
        assert!(crate::autoplay::nav::can_open_on_path(esm, base, true));
    }
    assert!(super::super::variable(esm, TIMER, "open").is_ok());
    for rid in [WALL, INNER, PANEL] {
        let (root, children) = commands(rid).unwrap();
        for &child in children {
            assert!(esm.terminals[&root]
                .items
                .iter()
                .any(|m| m.sub_menu_id == Some(child)));
            let confirmation = &esm.terminals[&child].items;
            assert_eq!(confirmation.len(), 1);
            assert!(!confirmation[0].result_script.is_empty());
        }
    }
}

#[test]
fn control_room_choices_are_limited_to_the_assigned_route_and_panel() {
    assert_eq!(assignment("VMQHouse1"), None);
    assert_eq!(assignment("VMQHouse2"), None);
    assert_eq!(assignment("VMQYesMan01"), Some(50));
    assert_eq!(assignment("VMQ02"), Some(10));
    assert_eq!(assignment("VMQ05"), Some(40));
    assert_eq!(commands(CASINO_LIFT), None);
    assert!(!commands(PANEL).unwrap().1.contains(&0x15c1bb));
}
