//! The active faction assignment brings out the Hidden Valley guard. His
//! escort takes the Courier's belongings and starts Still in the Dark. Let the
//! original greetings, inventory and collar scripts release the player.
use super::{active, dist, row, target, weather, AppOverlay, Goal, InputFrame, Vec3, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::{CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B};
use openbryo_world::script::{get_quest_var, scda_calls_function, FN_SET_ENEMY};

mod observe;
mod road;
pub(super) use observe::Visit;
pub(super) use road::{Road, SPRING};

const SIDE: u32 = 0x15d79d;
const DIALOGUE: u32 = 0xe327c;
const BUNKER: u32 = 0xad6aa;
const FOYER: u32 = 0xd7504;
const ENTRY: u32 = 0xe27f6;
const OUTER: u32 = 0xe27fa;
const INTERCOM: u32 = 0xe27fc;
const SECURITY: u32 = 0xda1c6;
const PALADIN: u32 = 0xa41b4;
const STASH: u32 = 0xe3669;
const INSIDE: u32 = 0xda1c7;
const OUTSIDE: u32 = 0xacd7e;
const HALL: u32 = 0xd7506;
const RAMOS: u32 = 0xe2807;
const CHECKPOINT: u32 = 0xa46cc;
const DOWN: u32 = 0xd77d4;
const STAIRS: u32 = 0xe298c;
const COMMAND: u32 = 0xd7505;
const ELDER: u32 = 0xe2f87;
const SUPER_SLEDGE: u32 = 0x166b79;
const UP: u32 = 0xd77d5;
const CAMP: u32 = 0xe508b;
const RANGER: u32 = 0xacd6f;
const CAMP_ENTRY: u32 = 0xad6ab;
const CAMP_EXIT: u32 = 0xacd7d;
const PANEL: u32 = 0x1645f5;
const MENU: u32 = 0x1645e2;
const CONFIRM: u32 = 0x1645e0;
const BLAST: u32 = 0x160091;
pub(super) const SCHULER: u32 = 0xe2808;
pub(super) const SCHULER_BASE: u32 = 0xe27e6;
#[cfg(test)]
const SCHULER_CHEST: u32 = 0x16a236;
const FIRST_AID_KITS: &[u32] = &[0xda3f9, 0xda435];
const TURRET_PANEL: u32 = 0xda3d1;
const TURRET_MENU: u32 = 0x166b51;
const TURRET_SUB: u32 = 0x166b52;
const TURRET_ALLOW: u32 = 0x166b53;
const TURRET_FACTION: u32 = 0x166b4e;
const BOS_FACTION: u32 = 0x1d3fe;

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
enum Task {
    Contact,
    Resolve,
    Leave,
}

fn assignment(edid: &str, index: i32) -> Option<Task> {
    match (edid, index) {
        ("VMQHouse5", 60) | ("VMQ02", 70) | ("VMQ05", 50) => Some(Task::Resolve),
        // Side Bets asks only for contact. Its optional follow-up points
        // back to Yes Man, even while the Courier is still under escort.
        ("VMQYesMan02", 100 | 102) => Some(Task::Contact),
        ("VMQHouse5", 64) | ("VMQ02", 75) | ("VMQ05", 55) => Some(Task::Leave),
        _ => None,
    }
}

fn mission(v: &View<'_>, q: &QuestRecord, index: i32) -> Option<Task> {
    let task = assignment(&q.edid, index)?;
    if q.edid == "VMQYesMan02" && (super::nellis::recruiting(v, q) || active(v, q.form_id, 22)) {
        return None;
    }
    if !active(v, q.form_id, index)
        || v.rpg.failed_quests.contains(&q.form_id)
        || v.rpg.stopped_quests.contains(&q.form_id)
    {
        return None;
    }
    if index == 102
        && !(v.rpg.completed_objectives.contains(&(q.form_id, 100))
            && get_quest_var(v.esm, v.rpg, DIALOGUE, "MetWithBrotherhood") == Some(1.))
    {
        return None;
    }
    Some(task)
}

fn armed(v: &View<'_>) -> bool {
    get_quest_var(v.esm, v.rpg, DIALOGUE, "GeneratorSetToBlow") == Some(1.)
}

fn approach(v: &View<'_>, id: u32) -> Option<(u32, Goal)> {
    target(v, id, false, false).and_then(|(g, _)| (!matches!(g, Goal::Shoot(_))).then_some((id, g)))
}

fn at(v: &View<'_>, id: u32) -> Result<Option<(u32, Goal)>, String> {
    approach(v, id)
        .map(Some)
        .ok_or_else(|| format!("No reachable Hidden Valley target {id:08X}"))
}

fn stored(v: &View<'_>) -> bool {
    v.rpg
        .container_contents
        .get(&STASH)
        .is_some_and(|items| items.iter().any(|i| i.count > 0))
}

pub(super) fn free_to_report(v: &View<'_>) -> bool {
    v.rpg.quest_stage(SIDE) >= 15
        && v.rpg.completed_objectives.contains(&(SIDE, 9))
        && !stored(v)
        && v.rpg.fast_travel_enabled
        && get_quest_var(v.esm, v.rpg, DIALOGUE, "MetWithBrotherhood") == Some(1.)
}

pub(super) fn travelling(v: &View<'_>, q: &QuestRecord, index: i32) -> bool {
    matches!(mission(v, q, index), Some(Task::Resolve | Task::Contact))
        && (index != 102 || active(v, SIDE, 5) || active(v, SIDE, 9))
}

pub(super) fn evacuating(v: &View<'_>, q: &QuestRecord, index: i32) -> bool {
    mission(v, q, index) == Some(Task::Resolve)
        && armed(v)
        && v.world
            .is_some_and(|w| matches!(w.scene.cell_form_id, Some(FOYER | HALL | COMMAND)))
}

fn clinic_prep_needed(task: Task, reported: bool, armed: bool) -> bool {
    matches!(task, Task::Resolve | Task::Contact) && reported && !armed
}

fn turrets_reprogrammed(v: &View<'_>) -> bool {
    v.rpg
        .faction_runtime
        .reaction(Some(v.esm), TURRET_FACTION, BOS_FACTION)
        == openbryo_formats::factions::REACTION_ENEMY
}

fn clinic_prep_target(
    v: &View<'_>,
    task: Task,
    reported: bool,
    armed: bool,
    clinic_stocked: bool,
) -> Option<u32> {
    if !clinic_prep_needed(task, reported, armed) {
        return None;
    }
    let w = v.world?;
    if let Some(&kit) = FIRST_AID_KITS.iter().find(|&&kit| {
        w.scene
            .containers
            .iter()
            .any(|c| c.form_id == kit && c.lock.is_none())
            && !v
                .rpg
                .container_contents
                .get(&kit)
                .is_some_and(Vec::is_empty)
    }) {
        return Some(kit);
    }
    if !clinic_stocked
        && v.rpg.caps > 0
        && w.scene
            .actors
            .iter()
            .zip(&w.runtimes)
            .any(|(a, rt)| a.form_id == SCHULER && rt.is_alive_active() && !rt.hostile)
    {
        return Some(SCHULER);
    }
    if task == Task::Resolve
        && !turrets_reprogrammed(v)
        && v.rpg.skill(crate::Skill::Science) >= 75
        && w.scene
            .terminals
            .iter()
            .any(|t| t.form_id == TURRET_PANEL && t.base_id == TURRET_MENU)
    {
        return Some(TURRET_PANEL);
    }
    None
}

impl Road {
    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        index: i32,
    ) -> Result<Option<(u32, Goal)>, String> {
        let (Some(w), Some(task)) = (v.world, mission(v, q, index)) else {
            return Ok(None);
        };
        let foot = w.player.foot_pos;
        let wait = |id| Ok(Some((id, Goal::Reach(foot))));
        let state = v.rpg.quest_stage(SIDE);
        let ranger = active(v, SIDE, 5);
        let reported = state >= 15 && v.rpg.completed_objectives.contains(&(SIDE, 9));
        let contacted = task == Task::Contact && index == 102;
        let leave = (contacted && reported) || (task == Task::Resolve && armed(v));
        if !w.scene.is_interior && w.world_edid == "WastelandNV" {
            if task == Task::Leave {
                if armed(v)
                    && !v.rpg.fast_travel_enabled
                    && w.scene
                        .triggers
                        .iter()
                        .any(|t| t.form_id == BLAST && t.contains_actor(foot))
                {
                    return wait(BLAST);
                }
                return Ok(None);
            }
            if leave {
                if contacted {
                    return Ok(None);
                }
                let blast = w
                    .scene
                    .triggers
                    .iter()
                    .find(|t| t.form_id == BLAST)
                    .ok_or("Hidden Valley exit scene has no blast trigger")?;
                if blast.contains_actor(foot) {
                    return wait(BLAST);
                }
                // The bunker door is below this volume. Climb onto the lip
                // southeast of the entrance before waiting for the sequence.
                return Ok(Some((
                    BLAST,
                    Goal::Reach(blast.pos.add(Vec3::new(-530., -795., 0.))),
                )));
            }
            let returning = active(v, SIDE, 9);
            if (ranger || returning)
                && state == 10
                && !v.rpg.fast_travel_enabled
                && v.rpg.item_count(0xe3791) > 0
            {
                return self.ranger_walk(v, returning);
            }
            if ranger {
                return at(v, CAMP_ENTRY);
            }
            if returning {
                return at(v, BUNKER);
            }
            if contacted {
                return Ok(None);
            }
            return self.approach(v);
        }
        if task == Task::Leave {
            return Ok(None);
        }
        let cell = w.scene.cell_form_id;
        if !matches!(cell, Some(FOYER | HALL | COMMAND | CAMP)) {
            return Ok(None);
        }
        if task == Task::Contact && reported && cell == Some(COMMAND) {
            return at(v, UP);
        }
        if v.rpg.failed_quests.contains(&SIDE) {
            return Err("Hidden Valley escort failed".into());
        }
        let trigger = |id| {
            w.scene
                .triggers
                .iter()
                .find(|t| t.form_id == id)
                .ok_or_else(|| format!("Missing Hidden Valley trigger {id:08X}"))
        };
        let rid = match cell {
            Some(FOYER) if state == 0 => {
                let waiting = get_quest_var(v.esm, v.rpg, DIALOGUE, "HowPlayerEntered") == Some(5.);
                if !waiting {
                    if w.scene
                        .swing_doors
                        .iter()
                        .any(|d| d.refr_form_id == ENTRY && !d.is_open)
                    {
                        return at(v, ENTRY);
                    }
                    return Ok(Some((OUTER, Goal::Reach(trigger(OUTER)?.pos))));
                }
                // The dialogue script starts its own two-second fade and
                // takes the equipment before the player's next room loads.
                if v.rpg.said_infos.contains(&0xe2849) || stored(v) {
                    return wait(PALADIN);
                }
                PALADIN
            }
            Some(FOYER) if stored(v) => STASH,
            Some(FOYER) if ranger || leave => OUTSIDE,
            Some(FOYER) if active(v, SIDE, 9) && !v.rpg.unlocked_refs.contains(&SECURITY) => {
                INTERCOM
            }
            Some(FOYER) => INSIDE,
            Some(CAMP) if ranger => {
                return target(v, RANGER, false, false)
                    .map(|(g, _)| Some((RANGER, g)))
                    .ok_or_else(|| format!("No reachable Hidden Valley target {RANGER:08X}"));
            }
            Some(CAMP) => CAMP_EXIT,
            Some(HALL) if armed(v) => STAIRS,
            Some(HALL) if state == 0 => {
                // Ramos's fade runs only while the player is in his trigger.
                let checkpoint = trigger(CHECKPOINT)?;
                if !checkpoint.contains_actor(foot) {
                    return Ok(Some((CHECKPOINT, Goal::Reach(checkpoint.pos))));
                }
                RAMOS
            }
            Some(HALL) if active(v, SIDE, 9) => ELDER,
            Some(HALL) => clinic_prep_target(v, task, reported, armed(v), self.clinic_stocked())
                .unwrap_or(if leave { STAIRS } else { DOWN }),
            Some(COMMAND) if leave => UP,
            Some(COMMAND)
                if active(v, SIDE, 1)
                    && q.edid == "VMQ02"
                    && !v.rpg.destroyed_refs.contains(&SUPER_SLEDGE)
                    && w.scene.world_items.iter().any(|it| it.form_id == SUPER_SLEDGE) =>
            {
                SUPER_SLEDGE
            }
            Some(COMMAND) if active(v, SIDE, 1) || active(v, SIDE, 9) => ELDER,
            Some(COMMAND) if ranger => return wait(ELDER),
            Some(COMMAND) if task == Task::Resolve && reported => PANEL,
            _ => return Ok(None),
        };
        at(v, rid)
    }
}

pub(super) fn priority(v: &View<'_>, q: &QuestRecord, index: i32, speaker: u32, info: u32) -> u8 {
    if !matches!(mission(v, q, index), Some(Task::Resolve | Task::Contact)) {
        return 0;
    }
    match (speaker, info) {
        (PALADIN, 0xa3cf5 | 0xe2849) | (RAMOS, 0xa3ce0) if v.rpg.quest_stage(SIDE) == 0 => 25,
        (ELDER, 0xacc65 | 0xacc0b) if active(v, SIDE, 1) => 25,
        (RANGER, 0x1632af) if active(v, SIDE, 5) && v.rpg.skill(crate::Skill::Speech) >= 50 => 26,
        (RANGER, 0x163298 | 0x16329f) if active(v, SIDE, 5) => 24,
        (RANGER, 0x1632a5 | 0xacc08 | 0xacc23 | 0xacc25) if active(v, SIDE, 5) => 23,
        (ELDER, 0xacd4e | 0x16329c | 0x16328d | 0xacc22 | 0xe3ed7 | 0xe284b)
            if active(v, SIDE, 9) =>
        {
            25
        }
        _ => 0,
    }
}

pub(super) fn controls(
    v: &View<'_>,
    q: &QuestRecord,
    goal: Option<(u32, i32, u32)>,
) -> Result<Option<InputFrame>, String> {
    let AppOverlay::Terminal(term) = v.overlay else {
        return Ok(None);
    };
    if term.terminal_ref_id == TURRET_PANEL {
        if !goal.is_some_and(|(id, i, rid)| {
            id == q.form_id && rid == TURRET_PANEL && mission(v, q, i) == Some(Task::Resolve)
        }) || !v.world.is_some_and(|w| {
            w.scene.cell_form_id == Some(HALL)
                && w.scene
                    .terminals
                    .iter()
                    .any(|t| t.form_id == TURRET_PANEL && t.base_id == TURRET_MENU)
        }) {
            return Err("Hidden Valley turret terminal outside the active assignment".into());
        }
        if !term.unlocked {
            return weather::play_words(term).map(Some);
        }
        if turrets_reprogrammed(v) {
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
        }
        let page = v
            .esm
            .terminals
            .get(&term.menu_id)
            .ok_or("Unknown turret terminal page")?;
        let choice = term
            .entry_indices
            .iter()
            .position(|&i| {
                page.items.get(i).is_some_and(|item| match term.menu_id {
                    TURRET_MENU => item.sub_menu_id == Some(TURRET_SUB),
                    TURRET_SUB => item.sub_menu_id == Some(TURRET_ALLOW),
                    TURRET_ALLOW => {
                        item.result_refs.contains(&TURRET_FACTION)
                            && scda_calls_function(&item.result_script, FN_SET_ENEMY)
                    }
                    _ => false,
                })
            })
            .ok_or("No visible turret targeting command on the current terminal page")?;
        if term.selected_entry == choice {
            println!(
                "[valley] console={TURRET_PANEL:08X} page={:08X} row={choice}",
                term.menu_id
            );
        }
        return Ok(Some(row(term.selected_entry, choice, CONTROLLER_BUTTON_A)));
    }
    if term.terminal_ref_id != PANEL {
        return Ok(None);
    }
    if !goal.is_some_and(|(id, i, rid)| {
        id == q.form_id && rid == PANEL && mission(v, q, i) == Some(Task::Resolve)
    }) || !v.world.is_some_and(|w| {
        w.scene.cell_form_id == Some(COMMAND)
            && w.scene
                .terminals
                .iter()
                .any(|t| t.form_id == PANEL && t.base_id == MENU)
    }) {
        return Err("Hidden Valley terminal outside the active assignment".into());
    }
    if !term.unlocked {
        return weather::play_words(term).map(Some);
    }
    if armed(v) {
        return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
    }
    let page = v
        .esm
        .terminals
        .get(&term.menu_id)
        .ok_or("Unknown bunker terminal page")?;
    let choice = term
        .entry_indices
        .iter()
        .position(|&i| {
            page.items.get(i).is_some_and(|item| match term.menu_id {
                MENU => item.sub_menu_id == Some(CONFIRM),
                CONFIRM => {
                    item.result_refs.contains(&DIALOGUE)
                        && scda_calls_function(&item.result_script, FN_SET_ENEMY)
                }
                _ => false,
            })
        })
        .ok_or("No visible bunker command on the current terminal page")?;
    if term.selected_entry == choice {
        println!(
            "[valley] console={PANEL:08X} page={:08X} row={choice}",
            term.menu_id
        );
    }
    Ok(Some(row(term.selected_entry, choice, CONTROLLER_BUTTON_A)))
}

// All branches require Medicine and Speech first. Spend extra points only
// once the player has the relevant late-game assignment. The NCR route has
// its own training plan with Moore.
pub(super) fn train(edid: &str, recruiting: bool, active: impl Fn(i32) -> bool) -> bool {
    match edid {
        "VMQHouse3" => recruiting || active(45),
        "VMQHouse4" => active(50) || active(52),
        "VMQHouse5" => active(60),
        "VMQ02" => recruiting || active(70),
        "VMQYesMan02" => recruiting || active(100),
        _ => false,
    }
}

#[test]
fn bunker_training_does_not_change_earlier_skills() {
    for (quest, step) in [
        ("VMQ02", 10),
        ("VMQYesMan01", 50),
        ("VMQHouse1", 12),
        ("VMQ05", 50),
    ] {
        assert!(!train(quest, false, |i| i == step));
    }
    for (quest, step) in [
        ("VMQ02", 70),
        ("VMQYesMan02", 100),
        ("VMQHouse4", 50),
        ("VMQHouse5", 60),
    ] {
        assert!(train(quest, false, |i| i == step));
    }
    for q in ["VMQHouse3", "VMQ02", "VMQYesMan02"] {
        assert!(train(q, true, |_| false));
    }
}

#[test]
fn only_the_requested_active_objective_can_select_the_terminal_route() {
    assert_eq!(assignment("VMQHouse5", 60), Some(Task::Resolve));
    assert_eq!(assignment("VMQHouse4", 60), None);
    assert_eq!(assignment("VMQ05", 50), Some(Task::Resolve));
    assert_eq!(assignment("VMQ05", 55), Some(Task::Leave));
    assert_eq!(assignment("VMQ05", 56), None);
    assert_eq!(assignment("VMQ02", 70), Some(Task::Resolve));
    assert_eq!(assignment("VMQ02", 75), Some(Task::Leave));
    assert_eq!(assignment("VMQ02", 20), None);
    assert_eq!(assignment("VMQYesMan02", 100), Some(Task::Contact));
    assert_eq!(assignment("VMQYesMan02", 102), Some(Task::Contact));
    assert_eq!(assignment("VMQYesMan02", 103), None);
}

#[test]
fn clinic_prep_only_runs_after_collar_removal_on_resolve_routes() {
    assert!(clinic_prep_needed(Task::Resolve, true, false));
    assert!(!clinic_prep_needed(Task::Resolve, false, false));
    assert!(!clinic_prep_needed(Task::Resolve, true, true));
    assert!(clinic_prep_needed(Task::Contact, true, false));
    assert!(!clinic_prep_needed(Task::Contact, false, false));
    assert!(!clinic_prep_needed(Task::Leave, true, false));
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    road::check(esm);
    for (cell, name) in [
        (FOYER, "HiddenValleyBunker1"),
        (CAMP, "HiddenValleyBunker2"),
        (HALL, "HiddenValley01"),
        (COMMAND, "HiddenValley02"),
    ] {
        assert_eq!(esm.find_interior_cell(name).unwrap().form_id, cell);
    }
    for (quest, step, target) in [
        ("VMQ02", 70, PANEL),
        ("VMQHouse5", 60, PANEL),
        ("VMQ05", 50, 0xcda74),
        ("VMQYesMan02", 100, 0xcda74),
        ("VMS55", 1, ELDER),
        ("VMS55", 5, RANGER),
        ("VMS55", 9, ELDER),
    ] {
        let q = esm.find_quest_by_edid(quest).unwrap();
        assert!(q
            .objectives
            .iter()
            .any(|o| o.index == step && o.target_refs.contains(&target)));
    }
    for actor in [PALADIN, RAMOS, ELDER, RANGER, SCHULER] {
        assert!(esm.persistent_actors.contains_key(&actor));
    }
    assert_eq!(esm.persistent_actors[&SCHULER].base_id, SCHULER_BASE);
    assert_eq!(esm.merchant_containers[&SCHULER].0, SCHULER_CHEST);
    let dlg = esm.dialogue();
    for (speaker, info) in [
        (PALADIN, 0xe2849),
        (RAMOS, 0xa3ce0),
        (ELDER, 0xacc65),
        (RANGER, 0x1632af),
        (SCHULER, 0x163abb),
    ] {
        let base = esm.persistent_actors[&speaker].base_id;
        assert!(dlg
            .infos
            .iter()
            .any(|i| i.form_id == info && i.allows_speaker(base)));
    }
    assert_eq!(esm.find_quest_by_edid("VMS55").unwrap().form_id, SIDE);
    for var in [
        "HowPlayerEntered",
        "GeneratorSetToBlow",
        "MetWithBrotherhood",
    ] {
        assert!(super::super::variable(esm, DIALOGUE, var).is_ok());
    }
    let page = &esm.terminals[&MENU];
    assert_eq!(
        openbryo_world::gameplay::required_science_skill(page.difficulty),
        100
    );
    assert!(page.items.iter().any(|m| m.sub_menu_id == Some(CONFIRM)));
    assert!(esm.terminals[&CONFIRM]
        .items
        .iter()
        .any(|item| item.result_refs.contains(&DIALOGUE)
            && scda_calls_function(&item.result_script, FN_SET_ENEMY)));
    let turrets = &esm.terminals[&TURRET_MENU];
    assert_eq!(
        openbryo_world::gameplay::required_science_skill(turrets.difficulty),
        75
    );
    assert!(turrets
        .items
        .iter()
        .any(|m| m.sub_menu_id == Some(TURRET_SUB)));
    assert!(esm.terminals[&TURRET_SUB]
        .items
        .iter()
        .any(|m| m.sub_menu_id == Some(TURRET_ALLOW)));
    assert!(esm.terminals[&TURRET_ALLOW]
        .items
        .iter()
        .any(|item| item.result_refs.contains(&TURRET_FACTION)
            && scda_calls_function(&item.result_script, FN_SET_ENEMY)));
}
