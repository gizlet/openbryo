//! Follow the Lucky 38 control-room assignment only for the route that asked
//! for it. Every door, terminal, filtered command and confirmation remains live.
use super::lucky38::CASINO_LIFT;
use super::{active, lucky38, row, target, AppOverlay, Goal, InputFrame, Pilot, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::{CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B};

const CASINO: u32 = 0x10d512;
const CONTROL: u32 = 0x10f23b;
const WALL: u32 = 0x14b0a7;
const WALL_DOOR: u32 = 0x116657;
const INNER: u32 = 0x15d879;
const INNER_LIFT: u32 = 0x14b266;
const PANEL: u32 = 0x14b271;
const BACK: u32 = 0x166664;
const HOUSE_STATE: u32 = 0x136fce;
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

fn requested(v: &View<'_>, q: &QuestRecord, objective: i32) -> bool {
    assignment(&q.edid) == Some(objective) && active(v, q.form_id, objective)
}

pub(super) fn goal(
    v: &View<'_>,
    q: &QuestRecord,
    objective: i32,
) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let Some(task) = assignment(&q.edid) else {
        return Ok(None);
    };
    let rid = if w.scene.cell_form_id == Some(CONTROL)
        && v.rpg.completed_objectives.contains(&(q.form_id, task))
        && v.rpg.get_global(v.esm, HOUSE_STATE) > 0.
    {
        BACK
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
        PANEL
    } else if !w.scene.is_interior && w.world_edid == "Lucky38World" {
        if v.rpg.unlocked_refs.contains(&INNER_LIFT) {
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
        let Some((root, allowed)) = commands(rid) else {
            return Ok(None);
        };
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
