//! Lucky 38's quest markers point at the elevator doors. While Victor
//! operates the lift, the conversation with him offers the floor selector.
use super::{active, dist, row, target, Goal, InputFrame, Vec3, View};
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

const CASINO: u32 = 0x0010_d512;
const PENTHOUSE_SCREEN: u32 = 0x0012_64c5;
const BASEMENT: u32 = 0x0012_21c4;
const BASEMENT_SCREEN: u32 = 0x0017_1b46;
const DEMONSTRATION: u32 = 0x0015_64f7;
const INDEPENDENT: u32 = 0x157321;
const ROBOT_SCREEN: u32 = 0x171b45;
const ROBOT_UPGRADE: u32 = 0x160705;
const GALLERY: u32 = 0x122c2d;
const CASINO_VICTOR: u32 = 0x0015_725f;
const PENTHOUSE_VICTOR: u32 = 0x0015_7262;
const PENTHOUSE_LANDING: u32 = 0x0011_6a55;
const VICTOR_MENU: u32 = 0x0015_7263;
const DOOR_MENU: u32 = 0x0011_6a54;
pub(super) const CASINO_LIFT: u32 = 0x0011_6a5b;
const PENTHOUSE_LIFT: u32 = 0x0011_6a56;

pub(super) fn lift_door(id: u32) -> bool {
    matches!(id, CASINO_LIFT | PENTHOUSE_LIFT)
}
const CHIP: u32 = 0x0011_64fb;
const HOUSE_FOUR: u32 = 0x0014_7888;
const HOUSE_SIX: u32 = 0x0014_788a;
const HOUSE_SEVEN: u32 = 0x0015_99cd;
const HOUSE_EIGHT: u32 = 0x0014_788b;
const INVESTIGATION: u32 = 0x0011_0a63;

// House's assignment also opens the receptionist's lead in How Little We
// Know. Continue with that quest's own live markers after the first talk.
pub(super) fn investigating(v: &View<'_>, id: u32) -> bool {
    id == HOUSE_FOUR
        && active(v, id, 50)
        && (active(v, INVESTIGATION, 1) || v.rpg.completed_objectives.contains(&(INVESTIGATION, 1)))
}

// Rank only replies already offered for this speaker. Some player topics
// point to the same INFO, including the direct offer to deliver the chip.
pub(super) fn priority(v: &View<'_>, speaker: u32, info: u32) -> u8 {
    if speaker != PENTHOUSE_SCREEN {
        return 0;
    }
    match info {
        // After Benny flees, ask where he took the chip, then hear House's
        // plan. The alternative farewell adds the optional return objective.
        0x14eac0 if v.rpg.item_count(CHIP) == 0 => 26,
        0x1599c7 | 0x120f0f | 0x155104 if active(v, 0x147885, 12) => 26,
        0x120f26 | 0x120f0e if v.rpg.item_count(CHIP) > 0 => 26,
        0x120f24 | 0x120efe if v.rpg.item_count(CHIP) > 0 => 24,
        0x14b644 | 0x120f08 | 0x14b65c | 0x120f00 => 25,
        0x120f17 | 0x120f0b => 24,
        0x14188f if active(v, 0x147887, 45) => 26,
        0x14ead3 if investigating(v, HOUSE_FOUR) => 26,
        0x14188e if active(v, HOUSE_FOUR, 52) => 26,
        0x1418aa if v.quest_done("VMQHouse4") && !v.quest_done("VMQHouse5") => 26,
        0x126d8d if active(v, 0x147889, 64) => 26,
        0x1418a1 if v.quest_done("VMQHouse5") && !v.quest_done("VMQHouse6") => 26,
        0x126d89 if v.quest_done("VMQHouse6") && !v.quest_done("VMQHouse7") => 26,
        0x15510f | 0x155107 if active(v, HOUSE_SEVEN, 76) => 26,
        // First ask for time to prepare. This displays the final assignment
        // before a second conversation can open the commitment warning.
        0x155105 | 0x155436 | 0x155438 if v.quest_done("VMQHouse7") => 25,
        0x15eb61 if v.quest_done("VMQHouse7") && !active(v, HOUSE_EIGHT, 80) => 26,
        0x15eb69 if active(v, HOUSE_EIGHT, 80) => 26,
        _ => 0,
    }
}

#[derive(Default)]
pub(super) struct Demonstration {
    objective: i32,
    heard: std::collections::BTreeSet<(u32, u8)>,
    quiet: f32,
    independent_demo: bool,
    robot_line: Option<u32>,
}

// Only walk through the trigger on the assigned basement visit. The trigger
// itself starts the upgrade timer and the script drives both transitions.
pub(super) fn gallery(v: &View<'_>) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    if w.scene.cell_form_id != Some(BASEMENT)
        || v.rpg.quest_stage(INDEPENDENT) != 75
        || !active(v, INDEPENDENT, 30)
    {
        return Ok(None);
    }
    let trigger = w
        .scene
        .triggers
        .iter()
        .find(|t| {
            t.form_id == GALLERY
                && t.base_id == 0x122c2c
                && t.script_id == 0x1285cc
                && v.rpg.is_ref_enabled(v.esm, t.form_id)
        })
        .ok_or("Missing active Securitron gallery entrance")?;
    Ok(Some((GALLERY, Goal::Reach(trigger.pos))))
}

impl super::Pilot {
    // Record actual spoken lines on both input and independent replay. An
    // already-upgraded tower uses a different greeting and skips this tour.
    pub(in super::super) fn observe_gallery(
        &mut self,
        v: &View<'_>,
        frame: u64,
    ) -> Result<(), String> {
        let Some(w) = v.world.filter(|w| w.scene.cell_form_id == Some(BASEMENT)) else {
            return Ok(());
        };
        let stage = v.rpg.quest_stage(INDEPENDENT);
        if stage == 75 && active(v, INDEPENDENT, 30) && !self.demo.independent_demo {
            println!("[gallery] f={frame} entered basement objective=30");
            self.demo.independent_demo = true;
        }
        if !self.demo.independent_demo {
            return Ok(());
        }
        if let Some(line) = w.director.current_scene_line.as_ref().filter(|l| {
            l.started && l.speaker_ref_id == ROBOT_SCREEN && l.topic_id == ROBOT_UPGRADE
        }) {
            if self.demo.track_robot_line(line.info_form_id)? {
                println!(
                    "[gallery] f={frame} stage={stage} speaker={ROBOT_SCREEN:08X} info={:08X}",
                    line.info_form_id
                );
            }
        }
        if stage == 100
            && (self.demo.robot_line != Some(0x160732)
                || !v.rpg.completed_objectives.contains(&(INDEPENDENT, 34))
                || v.rpg.get_global(v.esm, 0x120f2f) != 1.)
        {
            return Err(
                "Independent basement demonstration ended before the last upgrade line".into(),
            );
        }
        Ok(())
    }
}

impl Demonstration {
    fn track_robot_line(&mut self, id: u32) -> Result<bool, String> {
        if self.robot_line == Some(id) {
            return Ok(false);
        }
        let expected = self.robot_line.map_or(0x160724, |i| i + 1);
        if id != expected || id > 0x160732 {
            return Err(format!(
                "Expected gallery line {expected:08X}, got {id:08X}"
            ));
        }
        self.robot_line = Some(id);
        Ok(true)
    }

    pub(super) fn independent(&mut self, v: &View<'_>, dt: f32) -> Result<bool, String> {
        let Some(w) = v.world else { return Ok(false) };
        let stage = v.rpg.quest_stage(INDEPENDENT);
        let step = if !w.scene.is_interior
            && w.world_edid == "Lucky38World"
            && stage == 75
            && active(v, INDEPENDENT, 30)
        {
            30
        } else if w.scene.cell_form_id == Some(BASEMENT)
            && matches!(stage, 75 | 80 | 100)
            && v.rpg.completed_objectives.contains(&(INDEPENDENT, 30))
            && v.rpg.displayed_objectives.contains(&(INDEPENDENT, 34))
        {
            // The last two spoken pages can run after 34 completes. Remain
            // here until the original controller returns us to the tower.
            34
        } else {
            return Ok(false);
        };
        let response = w
            .director
            .current_scene_line
            .as_ref()
            .filter(|l| {
                l.started && l.speaker_ref_id == ROBOT_SCREEN && l.topic_id == ROBOT_UPGRADE
            })
            .map(|l| (l.info_form_id, l.response_num));
        self.observe(step, response, dt)?;
        Ok(true)
    }

    // Each floor change is scripted. In between, the player walks to the
    // gallery marker, triggering the live SayTo sequence. Count new spoken
    // responses as progress, retaining the 30s guard during any silence.
    pub(super) fn watching(&mut self, v: &View<'_>, quest: u32, dt: f32) -> Result<bool, String> {
        let Some(w) = v.world else { return Ok(false) };
        if v.rpg.quest_stage(quest) != 25 {
            return Ok(false);
        }
        let objective =
            if !w.scene.is_interior && w.world_edid == "Lucky38World" && active(v, quest, 25) {
                25
            } else if w.scene.cell_form_id == Some(BASEMENT)
                && (active(v, quest, 26)
                    // The last INFO completes 26 on Begin and displays 27 on End.
                    || (v.rpg.completed_objectives.contains(&(quest, 26))
                        && !v.rpg.displayed_objectives.contains(&(quest, 27))))
            {
                26
            } else if w.scene.cell_form_id == Some(BASEMENT) && active(v, quest, 27) {
                27
            } else {
                return Ok(false);
            };
        let response = w
            .director
            .current_scene_line
            .as_ref()
            .filter(|l| {
                l.started && l.speaker_ref_id == BASEMENT_SCREEN && l.topic_id == DEMONSTRATION
            })
            .map(|l| (l.info_form_id, l.response_num));
        self.observe(objective, response, dt)?;
        Ok(true)
    }

    fn observe(
        &mut self,
        objective: i32,
        response: Option<(u32, u8)>,
        dt: f32,
    ) -> Result<(), String> {
        if self.objective != objective {
            self.objective = objective;
            self.quiet = 0.;
        }
        if let Some((info, number)) = response.filter(|&key| self.heard.insert(key)) {
            println!("[route] Lucky 38 demonstration INFO={info:08X} response={number}");
            self.quiet = 0.;
        }
        self.quiet += dt;
        if self.quiet > 30. {
            return Err(format!(
                "No progress at Lucky 38 QOBJ {objective} after {} responses",
                self.heard.len()
            ));
        }
        Ok(())
    }
}

// These are original button indices in Victor's message, before filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Floor {
    Casino = 2,
    Penthouse = 5,
}

fn house_destination(objective: i32, has_chip: bool) -> Option<Floor> {
    match objective {
        5 | 45 | 47 | 52 | 53 | 62 | 64 | 71 | 72 | 78 | 80 => Some(Floor::Penthouse),
        40 | 42 | 50 | 60 | 70 | 76 => Some(Floor::Casino),
        10 | 20 if has_chip => Some(Floor::Penthouse),
        10 | 12 if !has_chip => Some(Floor::Casino),
        _ => None,
    }
}

pub(super) fn house_goal(v: &View<'_>, objective: i32) -> Result<Option<(u32, Goal)>, String> {
    if matches!(objective, 70..=72) {
        let path = openbryo_world::script::get_quest_var(v.esm, v.rpg, 0x131f08, "bHousePath");
        if !active(v, HOUSE_SIX, objective) || path != Some(1.) {
            return Err(format!(
                "No live protection request for House objective {objective}"
            ));
        }
        if objective == 72
            && !(v.stage("VMQ03a") == 100
                && v.quest_done("VMQ03a")
                && v.rpg.stopped_quests.contains(&0x131f08)
                && v.rpg.get_global(v.esm, 0x124b1e) == 1.)
        {
            return Err("Successful Kimball report unsupported by the actual visit".into());
        }
        if objective == 71
            && openbryo_world::script::get_quest_var(v.esm, v.rpg, 0x131f08, "bVisitCancelled")
                != Some(1.)
        {
            return Err("House cancellation report requires an actual cancellation".into());
        }
    }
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
    // The second House quest retires the operator and enables the door's
    // own OnActivate script. Its menu has a different button order.
    if v.stage("VDialogueLucky38Entrance") == 10 && !v.rpg.is_ref_enabled(v.esm, actor) {
        let door = match floor {
            Floor::Penthouse => CASINO_LIFT,
            Floor::Casino => PENTHOUSE_LIFT,
        };
        let Some((goal @ (Goal::Door(_) | Goal::SwingDoor(_)), _)) = target(v, door, false, false)
        else {
            return Err(format!("Missing scripted elevator {door:08X}"));
        };
        return Ok(Some((door, goal)));
    }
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
    // Victor and the door script present the same destinations in different
    // orders. Check the physical operator before interpreting the row.
    let Some(w) = v.world else { return Ok(None) };
    let casino = w.scene.cell_form_id == Some(CASINO);
    let penthouse = !w.scene.is_interior && w.world_edid == "Lucky38World";
    let (message, floor) = match operator {
        CASINO_VICTOR if casino => (VICTOR_MENU, Floor::Penthouse as usize),
        PENTHOUSE_VICTOR if penthouse => (VICTOR_MENU, Floor::Casino as usize),
        CASINO_LIFT if casino => (DOOR_MENU, 1),
        PENTHOUSE_LIFT
            if penthouse
                && w.scene.swing_doors.iter().any(|d| {
                    d.refr_form_id == operator
                        && Some(&d.base_id) == v.esm.door_bases.get(&CASINO_LIFT)
                }) =>
        {
            (DOOR_MENU, 4)
        }
        _ => return Ok(None),
    };
    let record = v
        .esm
        .messages
        .get(&message)
        .ok_or("Missing Lucky 38 floor menu")?;
    if !m.matches_record(record) {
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
        println!("[route] Lucky 38 operator={operator:08X} message={message:08X} floor={floor} row={choice}");
    }
    Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)))
}

pub(super) fn offered_floor(
    m: &crate::MessageBoxState,
    buttons: &[String],
    floor: usize,
) -> Option<usize> {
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
    assert_eq!(
        esm.find_interior_cell("Lucky38BasementFloorB2")
            .unwrap()
            .form_id,
        BASEMENT
    );
    let screen = esm.persistent_actors[&BASEMENT_SCREEN].base_id;
    assert_eq!(esm.persistent_actors[&PENTHOUSE_SCREEN].base_id, screen);
    let dialogue = esm.dialogue();
    // The briefing is a linked response, a TCFU and two linked answers.
    let info = |id| dialogue.infos.iter().find(|i| i.form_id == id).unwrap();
    for (from, answer) in [
        (0x14eac0, 0x1599c7),
        (0x120f07, 0x120f0f),
        (0x120f0f, 0x155104),
    ] {
        assert!(info(from).linked_topics.contains(&info(answer).dial_id));
    }
    assert!(info(0x1599c7).follow_up_infos.contains(&0x120f07));
    let mut assigned = false;
    for script in &info(0x155104).result_scripts {
        super::dialogue::effects(script, |op, quest, index| {
            assigned |= op == openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED
                && quest == 0x147886
                && index == Some(30);
        });
    }
    assert!(assigned);
    let briefing = info(0x1418c2);
    for (quest, task) in [(HOUSE_FOUR, 50), (INVESTIGATION, 1)] {
        let mut assigned = false;
        for script in briefing.result_scripts.iter().chain(&briefing.end_scripts) {
            super::dialogue::effects(script, |op, q, index| {
                assigned |= op == openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED
                    && q == quest
                    && index == Some(task);
            });
        }
        assert!(assigned);
        let objective = esm.quests[&quest]
            .objectives
            .iter()
            .find(|o| o.index == task)
            .unwrap();
        assert!(objective.target_refs.contains(&0x127954));
        assert!(objective.target_refs.contains(&PENTHOUSE_LIFT));
    }
    assert!(info(0x14188f).follow_up_infos.contains(&0x1418c2));
    assert_eq!(
        esm.find_quest_by_edid("VMQHouse6").unwrap().form_id,
        HOUSE_SIX
    );
    assert_eq!(
        esm.find_quest_by_edid("VMQHouse7").unwrap().form_id,
        HOUSE_SEVEN
    );
    assert_eq!(
        esm.find_quest_by_edid("VMQHouse8").unwrap().form_id,
        HOUSE_EIGHT
    );
    for (greeting, response) in [
        (0x14eade, 0x1418a1),
        (0x125eb9, 0x126d89),
        (0x155113, 0x15510f),
        (0x125ebd, 0x15eb61),
        (0x125ebd, 0x15eb69),
    ] {
        assert!(info(greeting)
            .linked_topics
            .contains(&info(response).dial_id));
    }
    assert!(info(0x126d89).follow_up_infos.contains(&0x155113));
    for (line, quest, objective) in [
        (0x1418a1, HOUSE_SIX, 70),
        (0x155113, HOUSE_SEVEN, 76),
        (0x15eb61, HOUSE_EIGHT, 80),
    ] {
        let mut found = false;
        let item = info(line);
        for script in item.result_scripts.iter().chain(&item.end_scripts) {
            super::dialogue::effects(script, |op, q, i| {
                found |= op == openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED
                    && q == quest
                    && i == Some(objective)
            });
        }
        assert!(found, "Missing displayed assignment at {line:08X}");
    }
    assert!(briefing.linked_topics.contains(&info(0x14ead3).dial_id));
    let robot = esm.persistent_actors[&ROBOT_SCREEN].base_id;
    assert_eq!(esm.resolve_object_script(0x122c2c), Some(0x1285cc));
    assert!(esm.scripts[&0x1285cc].refs.contains(&0x174561));
    for id in 0x160724..=0x160732 {
        let line = info(id);
        assert_eq!(
            (line.dial_id, line.speaker_id),
            (ROBOT_UPGRADE, Some(robot))
        );
    }
    let mut completion = false;
    for script in &info(0x160732).end_scripts {
        super::dialogue::effects(script, |op, q, n| {
            completion |=
                op == openbryo_world::script::FN_SET_STAGE && q == INDEPENDENT && n == Some(100);
        });
    }
    assert!(completion);
    for info in [0x1564fa, 0x15827c] {
        assert!(dialogue.topic_infos[&DEMONSTRATION].iter().any(|&index| {
            let line = &dialogue.infos[index];
            line.form_id == info && line.speaker_id == Some(screen) && line.is_say_once()
        }));
    }
    for actor in [CASINO_VICTOR, PENTHOUSE_VICTOR] {
        assert!(delay_slot(esm, actor).is_some());
    }
    let record = &esm.messages[&VICTOR_MENU];
    let door = &esm.messages[&DOOR_MENU];
    for (floor, index) in [(Floor::Casino, 4), (Floor::Penthouse, 1)] {
        assert!(!record.buttons[floor as usize].trim().is_empty());
        assert_eq!(
            record.buttons[floor as usize].trim(),
            door.buttons[index].trim()
        );
    }
    // The XTEL sidecar is checked in verify_source_tables. Both placements
    // share this script, including the upper leaf without its own portal.
    let script = esm.resolve_object_script(0x112069).unwrap();
    assert!(esm.scripts[&script].refs.contains(&DOOR_MENU));
    assert!(esm.door_owners.contains_key(&PENTHOUSE_LIFT));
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
    assert_eq!(house_destination(40, true), Some(Floor::Casino));
    assert_eq!(house_destination(45, false), Some(Floor::Penthouse));
    assert_eq!(house_destination(50, false), Some(Floor::Casino));
    assert_eq!(house_destination(52, false), Some(Floor::Penthouse));
    assert_eq!(house_destination(60, false), Some(Floor::Casino));
    assert_eq!(house_destination(64, false), Some(Floor::Penthouse));
    for objective in [70, 76] {
        assert_eq!(house_destination(objective, false), Some(Floor::Casino));
    }
    for objective in [71, 72, 78, 80] {
        assert_eq!(house_destination(objective, false), Some(Floor::Penthouse));
    }
    assert_eq!(house_destination(74, false), None);
}

#[test]
fn floor_selection_requires_an_offered_button_and_matching_label() {
    let buttons = ["Stay", "B", "C", "S", "L", "P"].map(String::from);
    let mut m = crate::MessageBoxState {
        record_id: None,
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

#[test]
fn independent_display_detects_skips_and_does_not_recount_spoken_frames() {
    let mut demo = Demonstration::default();
    assert!(demo.track_robot_line(0x160725).is_err());
    for id in 0x160724..=0x160732 {
        assert!(demo.track_robot_line(id).unwrap());
        assert!(!demo.track_robot_line(id).unwrap());
        assert!(demo.track_robot_line(id + 2).is_err());
    }
    assert!(demo.track_robot_line(0x160733).is_err());
}

#[test]
fn repeated_demonstration_lines_cannot_hide_a_stalled_quest() {
    let mut demo = Demonstration::default();
    for info in 1..=15 {
        assert!(demo.observe(26, Some((info, 1)), 5.).is_ok());
    }
    assert!(demo.observe(26, None, 20.).is_ok());
    assert!(demo.observe(26, Some((15, 1)), 6.).is_err());
    assert!(demo.observe(27, None, 3.).is_ok());
}
