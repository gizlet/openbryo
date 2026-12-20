//! Lucky 38's quest markers point at the elevator doors. While Victor
//! operates the lift, the conversation with him offers the floor selector.
use super::{dist, row, target, Goal, InputFrame, Vec3, View};
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

const CASINO: u32 = 0x0010_d512;
const CASINO_VICTOR: u32 = 0x0015_725f;
const PENTHOUSE_VICTOR: u32 = 0x0015_7262;
const PENTHOUSE_LANDING: u32 = 0x0011_6a55;
const VICTOR_MENU: u32 = 0x0015_7263;
const CHIP: u32 = 0x0011_64fb;

// These are original button indices in Victor's message, before filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Floor {
    Casino = 2,
    Penthouse = 5,
}

fn house_destination(objective: i32, has_chip: bool) -> Option<Floor> {
    match objective {
        5 => Some(Floor::Penthouse),
        10 | 20 if has_chip => Some(Floor::Penthouse),
        10 | 12 if !has_chip => Some(Floor::Casino),
        _ => None,
    }
}

pub(super) fn house_goal(v: &View<'_>, objective: i32) -> Result<Option<(u32, Goal)>, String> {
    let Some(floor) = house_destination(objective, v.rpg.item_count(CHIP) > 0) else {
        return Ok(None);
    };
    elevator(v, floor)
}

/// Only take over from the regular route while standing on the opposite
/// floor. This leaves entry, exit and quest-specific tasks with the caller.
pub(super) fn elevator(v: &View<'_>, floor: Floor) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let actor = match floor {
        Floor::Penthouse if w.scene.cell_form_id == Some(CASINO) => CASINO_VICTOR,
        Floor::Casino if !w.scene.is_interior && w.world_edid == "Lucky38World" => PENTHOUSE_VICTOR,
        _ => return Ok(None),
    };
    let Some((goal @ Goal::Actor(index), _)) = target(v, actor, false, false) else {
        return Err(format!(
            "No available Lucky 38 elevator operator {actor:08X}"
        ));
    };
    // An activation queues a talk package. Let the greeting and the
    // subsequent message run to completion without repeatedly pressing A.
    let slot = delay_slot(v.esm, actor).ok_or("Missing elevator operator script")?;
    if v.rpg
        .script_locals
        .get(&(actor, slot))
        .copied()
        .unwrap_or_default()
        != 0.
    {
        return Ok(Some((actor, Goal::Reach(w.player.foot_pos))));
    }
    if actor == PENTHOUSE_VICTOR {
        // A diagonal approach from the stairs points the reticle at the
        // scripted lift door. Walk across the landing to Victor's side
        // before turning to talk, keeping the ordinary interaction ray.
        let landing = v
            .esm
            .persistent_positions
            .get(&PENTHOUSE_LANDING)
            .ok_or("Missing penthouse landing")?;
        let center = w.runtimes[index].world_aabb.center();
        let approach = Vec3::new(center.x, landing[1], landing[2]);
        if dist(w.player.foot_pos, approach) > 32. && dist(w.player.foot_pos, center) > 210. {
            return Ok(Some((PENTHOUSE_LANDING, Goal::Reach(approach))));
        }
    }
    Ok(Some((actor, goal)))
}

fn delay_slot(esm: &crate::EsmIndex, actor: u32) -> Option<u16> {
    let script = esm.resolve_object_script(esm.persistent_actors.get(&actor)?.base_id)?;
    esm.scripts.get(&script)?.find_var_index("DelayCounter")
}

pub(super) fn prompt(
    v: &View<'_>,
    operator: u32,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    let floor = match operator {
        CASINO_VICTOR => Floor::Penthouse as usize,
        PENTHOUSE_VICTOR => Floor::Casino as usize,
        _ => return Ok(None),
    };
    let record = v
        .esm
        .messages
        .get(&VICTOR_MENU)
        .ok_or("Missing Lucky 38 floor menu")?;
    if record.cleaned_desc() != m.body {
        return Ok(None);
    }
    // CTDAs can hide intermediate rows. Check both the original index and
    // its localized label before pressing a button on the visible menu.
    let choice = offered_floor(m, &record.buttons, floor).ok_or_else(|| {
        format!(
            "Lucky 38 floor {floor} unavailable, offered {:?}",
            m.button_indices
        )
    })?;
    if choice == m.selected {
        println!("[route] Lucky 38 operator={operator:08X} floor={floor} row={choice}");
    }
    Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)))
}

fn offered_floor(m: &crate::MessageBoxState, buttons: &[String], floor: usize) -> Option<usize> {
    let i = m.button_indices.iter().position(|&id| id == floor as i32)?;
    (m.buttons.get(i)? == buttons.get(floor)?).then_some(i)
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert_eq!(
        esm.find_interior_cell("Lucky38CasinoFloor01")
            .unwrap()
            .form_id,
        CASINO
    );
    assert!(esm.persistent_positions.contains_key(&PENTHOUSE_LANDING));
    for actor in [CASINO_VICTOR, PENTHOUSE_VICTOR] {
        assert!(delay_slot(esm, actor).is_some());
    }
    let record = &esm.messages[&VICTOR_MENU];
    for floor in [Floor::Casino, Floor::Penthouse] {
        assert!(!record.buttons[floor as usize].trim().is_empty());
    }
}

#[test]
fn the_house_meeting_precedes_chip_recovery_and_return() {
    assert_eq!(house_destination(5, false), Some(Floor::Penthouse));
    assert_eq!(house_destination(10, false), Some(Floor::Casino));
    assert_eq!(house_destination(12, false), Some(Floor::Casino));
    assert_eq!(house_destination(12, true), None);
    assert_eq!(house_destination(10, true), Some(Floor::Penthouse));
    assert_eq!(house_destination(20, true), Some(Floor::Penthouse));
    assert_eq!(house_destination(25, false), None);
}

#[test]
fn floor_selection_requires_an_offered_button_and_matching_label() {
    let buttons = ["Stay", "B", "C", "S", "L", "P"].map(String::from);
    let mut m = crate::MessageBoxState {
        title: String::new(),
        body: String::new(),
        buttons: vec![buttons[0].clone(), buttons[5].clone()],
        button_indices: vec![0, 5],
        selected: 0,
        icon_path: None,
    };
    assert_eq!(offered_floor(&m, &buttons, 5), Some(1));
    assert_eq!(offered_floor(&m, &buttons, 2), None);
    m.button_indices[1] = 2;
    assert_eq!(offered_floor(&m, &buttons, 2), None);
    m.buttons.truncate(1);
    assert_eq!(offered_floor(&m, &buttons, 2), None);
}
