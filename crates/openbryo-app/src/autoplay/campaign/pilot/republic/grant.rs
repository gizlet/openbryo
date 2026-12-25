//! Follow Ranger Grant's actual briefing, morning handoff and observation
//! deck assignment. The timer and actors must run their own packages.
use super::super::{lucky38, row, InputFrame};
use super::{active, target, Goal, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;
use openbryo_world::script::get_quest_var;

const PROTECTION: u32 = 0x0013_1f08;
const DIALOGUE: u32 = 0x0013_a243;
const SPEECH: u32 = 0x0013_0c78;
const TIMER: u32 = 0x0014_46af;
const GRANT: u32 = 0x0013_721f;
const KIMBALL: u32 = 0x0012_fcd2;
const AIRCRAFT: u32 = 0x0012_fccd;
const PODIUM: u32 = 0x0013_0c75;
const OUTSIDE: u32 = 0x0013_1519;
const LADDER_UP: u32 = 0x0016_4c64;
const LADDER_DOWN: u32 = 0x0016_4c63;
const JENSEN: u32 = 0x0013_d482;
const SNIPER: u32 = 0x0012_fcee;
const BOMBER: u32 = 0x0013_4ff6;
const MOORE: u32 = 0x0012_06fe;
const SEARCH: u32 = 0x0013_56a8;
const OUTCOME: u32 = 0x0012_4b1e;
#[cfg(test)]
const GRANT_PACKAGE: u32 = 0x0013_9a7a;

// The aircraft search needs Repair or Explosives 50. Spend spare points
// after the clinic, Gomorrah and the Hidden Valley terminal. Side Bets can
// display 100 before the Nellis assignment and its return have finished.
pub(in super::super) fn train(name: &str, live: impl Fn(i32) -> bool) -> bool {
    match name {
        "VMQ05" => true,
        "VMQHouse5" => live(60) || live(62) || live(64),
        "VMQHouse6" => live(70) && !live(71) && !live(72) && !live(74),
        "VMQYesMan02" => !live(20) && !live(22) && (live(100) || live(102)),
        "VMQYesMan03" => live(75),
        _ => false,
    }
}

#[test]
fn repair_training_preserves_the_earlier_assignments() {
    let plan = |q: &str, steps: &[i32]| train(q, |i| steps.contains(&i));
    assert!(plan("VMQ05", &[30]));
    assert!(!plan("VMQHouse4", &[50]));
    assert!(plan("VMQHouse5", &[60]));
    assert!(plan("VMQHouse5", &[64]));
    assert!(plan("VMQHouse6", &[70]));
    assert!(!plan("VMQHouse6", &[70, 71]));
    assert!(!plan("VMQYesMan02", &[20, 100]));
    assert!(!plan("VMQYesMan02", &[22, 100]));
    assert!(plan("VMQYesMan02", &[102]));
    assert!(plan("VMQYesMan03", &[75, 80]));
    assert!(!plan("VMQYesMan03", &[80]));
    assert!(!plan("VMQ02", &[70]));
}

pub(in super::super) fn duty(v: &View<'_>, q: &QuestRecord) -> bool {
    if !matches!(q.edid.as_str(), "VMQ05" | "VMQHouse6" | "VMQYesMan03")
        || !matches!(v.rpg.quest_stage(PROTECTION), 10 | 20)
        || [q.form_id, PROTECTION]
            .into_iter()
            .any(|id| v.rpg.failed_quests.contains(&id) || v.rpg.stopped_quests.contains(&id))
    {
        return false;
    }
    match q.edid.as_str() {
        "VMQ05" => {
            v.rpg.quest_stage(q.form_id) == 60
                && (active(v, q.form_id, 60)
                    || v.rpg.completed_objectives.contains(&(q.form_id, 60)))
        }
        "VMQHouse6" => {
            active(v, q.form_id, 70)
                && get_quest_var(v.esm, v.rpg, PROTECTION, "bHousePath") == Some(1.)
        }
        "VMQYesMan03" => {
            active(v, q.form_id, 75)
                && get_quest_var(v.esm, v.rpg, PROTECTION, "bIndyPath") == Some(1.)
        }
        _ => false,
    }
}

pub(in super::super) fn outbound(v: &View<'_>, q: &QuestRecord) -> bool {
    matches!(q.edid.as_str(), "VMQHouse6" | "VMQYesMan03")
        && duty(v, q)
        && active(v, PROTECTION, 10)
}

/// Watching Bear Force One fly in and land at the podium during `VMQ03a QOBJ 20`,
/// or waiting by Ranger Grant during `VMQ03a QOBJ 60` until Colonel Moore starts
/// the speech (`iKimballStage >= 2`) and unlocks Grant's bomb-report dialogue.
pub(in super::super) fn watching_arrival(v: &View<'_>, q: &QuestRecord, rid: u32) -> bool {
    if !duty(v, q) {
        return false;
    }
    (rid == PODIUM && active(v, PROTECTION, 20))
        || (rid == GRANT
            && active(v, PROTECTION, 60)
            && get_quest_var(v.esm, v.rpg, SPEECH, "iKimballStage").unwrap_or(0.) < 2.)
}

fn task(v: &View<'_>) -> Option<i32> {
    // Reporting a lead takes precedence over the ongoing protection job.
    [60, 15, 10, 20]
        .into_iter()
        .find(|&o| active(v, PROTECTION, o))
}

#[derive(PartialEq)]
pub(super) struct Checkpoint {
    stage: u16,
    completed: bool,
    stopped: bool,
    failed: bool,
    outcome: i32,
    reports: [bool; 3],
    objective: Option<i32>,
    event: i32,
    location: i32,
    assignment: i32,
    roof: bool,
    flight: i32,
    speech: i32,
    explosives: i32,
    reported: i32,
    assassin: i32,
    sharpshooter: i32,
    fleeing: bool,
    security: [bool; 4],
    loss: [bool; 4],
    dialogue: Option<u32>,
    line: Option<(u32, u8)>,
}

fn mission(v: &View<'_>, var: &str) -> Result<i32, String> {
    get_quest_var(v.esm, v.rpg, PROTECTION, var)
        .map(|n| n as i32)
        .ok_or_else(|| format!("Missing VMQ03a.{var}"))
}

pub(super) fn observe(
    v: &View<'_>,
    frame: u64,
    last: &mut Option<Checkpoint>,
) -> Result<(), String> {
    let Some(w) = v.world else { return Ok(()) };
    let stage = v.rpg.quest_stage(PROTECTION);
    if stage == 0
        || last
            .as_ref()
            .is_some_and(|s| s.stage >= 100 && s.stage == stage && s.stopped)
    {
        return Ok(());
    }
    let owner = v
        .esm
        .resolve_object_script(0x130c72)
        .and_then(|s| v.esm.scripts.get(&s))
        .and_then(|s| s.find_var_index("active"))
        .ok_or("Missing presidential aircraft script")?;
    let actors = [GRANT, KIMBALL, SNIPER, BOMBER];
    let sample = Checkpoint {
        stage,
        completed: v.quest_done("VMQ03a"),
        stopped: v.rpg.stopped_quests.contains(&PROTECTION),
        failed: v.rpg.failed_quests.contains(&PROTECTION),
        outcome: v.rpg.get_global(v.esm, OUTCOME) as i32,
        reports: [(0x136166, 65), (0x14788a, 72), (0x15827d, 80)]
            .map(|(id, step)| active(v, id, step)),
        objective: task(v),
        event: get_quest_var(v.esm, v.rpg, TIMER, "nEvent").ok_or("Missing briefing event")? as i32,
        location: mission(v, "iGrahamLocation")?,
        assignment: mission(v, "iCaptainGrahamDialogStage")?,
        roof: mission(v, "bRoofAccess")? == 1,
        flight: v
            .rpg
            .script_locals
            .get(&(AIRCRAFT, owner))
            .copied()
            .unwrap_or_default() as i32,
        speech: get_quest_var(v.esm, v.rpg, SPEECH, "iKimballStage")
            .ok_or("Missing speech sequence")? as i32,
        explosives: mission(v, "iVertibirdBombActive")?,
        reported: mission(v, "iLegionSniperReported")?,
        assassin: mission(v, "AssassinAttack")?,
        sharpshooter: mission(v, "SharpshooterAttack")?,
        fleeing: mission(v, "iKimballFlee")? != 0,
        security: actors.map(|a| v.rpg.is_ref_enabled(v.esm, a)),
        loss: actors.map(|a| v.rpg.dead_actors.contains(&a)),
        dialogue: match v.overlay {
            crate::AppOverlay::Dialogue(d)
                if matches!(d.speaker_ref_id, GRANT | MOORE | JENSEN | SNIPER | BOMBER) =>
            {
                d.current_info_id
            }
            _ => None,
        },
        line: w
            .director
            .current_scene_line
            .as_ref()
            .filter(|l| l.started && matches!(l.speaker_ref_id, MOORE | GRANT | KIMBALL))
            .map(|l| (l.info_form_id, l.response_num)),
    };
    if last.as_ref() != Some(&sample) {
        let sniper_diag = w
            .scene
            .actors
            .iter()
            .enumerate()
            .find(|(_, a)| a.form_id == SNIPER)
            .map(|(idx, _)| {
                let rt = &w.runtimes[idx];
                let pack = w.radiant.actor_snapshot(idx).and_then(|s| s.active_pack_id);
                format!(
                    "in_scene({:?},[{:.0},{:.0},{:.0}],pack={pack:X?})",
                    rt.state, rt.pos.x, rt.pos.y, rt.pos.z
                )
            })
            .unwrap_or_else(|| "absent".to_string());
        let kimball_diag = w
            .scene
            .actors
            .iter()
            .enumerate()
            .find(|(_, a)| a.form_id == KIMBALL)
            .map(|(idx, _)| {
                let rt = &w.runtimes[idx];
                let pack = w.radiant.actor_snapshot(idx).and_then(|s| s.active_pack_id);
                format!(
                    "in_scene({:?},[{:.0},{:.0},{:.0}],pack={pack:X?})",
                    rt.state, rt.pos.x, rt.pos.y, rt.pos.z
                )
            })
            .unwrap_or_else(|| "absent".to_string());
        println!(
            "[protection] f={frame} room={} stage={stage} completed={} stopped={} failed={} outcome={} reports={:?} objective={:?} event={} location={} assignment={} roof={} flight={} speech={} explosives={} reported={} assassin={} sharp={} fleeing={} security={:?} loss={:?} sniper={sniper_diag} kimball={kimball_diag} info={:X?} line={:X?} repair={} hp={:.0}/{:.0}",
            w.current_cell,
            sample.completed,
            sample.stopped,
            sample.failed,
            sample.outcome,
            sample.reports,
            sample.objective,
            sample.event,
            sample.location,
            sample.assignment,
            sample.roof,
            sample.flight,
            sample.speech,
            sample.explosives,
            sample.reported,
            sample.assassin,
            sample.sharpshooter,
            sample.fleeing,
            sample.security,
            sample.loss,
            sample.dialogue,
            sample.line,
            v.rpg.skill(crate::Skill::Repair),
            v.rpg.hp,
            v.rpg.max_hp
        );
        *last = Some(sample);
    }
    Ok(())
}

pub(in super::super) fn offer(v: &View<'_>, q: &QuestRecord, actor: u32, info: u32) -> u8 {
    if actor == MOORE && q.edid == "VMQ05" {
        return match info {
            0x158180 if active(v, q.form_id, 45) => 21,
            0x136dc0 | 0x136dc1 if v.rpg.completed_objectives.contains(&(q.form_id, 45)) => 21,
            0x136db5 if v.rpg.completed_objectives.contains(&(q.form_id, 45)) => 20,
            0x136dc6 if active(v, q.form_id, 55) => 21,
            0x136dcd if active(v, q.form_id, 56) => 21,
            0x136dd7
                if active(v, q.form_id, 65)
                    && v.rpg.quest_stage(PROTECTION) == 100
                    && v.quest_done("VMQ03a")
                    && v.rpg.stopped_quests.contains(&PROTECTION) =>
            {
                21
            }
            _ => 0,
        };
    }
    if !duty(v, q) {
        return 0;
    }
    if actor == JENSEN
        && active(v, PROTECTION, 20)
        && matches!(info, 0x142db4 | 0x142db5)
        && request_access(v)
    {
        return 23;
    }
    if actor != GRANT {
        return 0;
    }
    match info {
        // Ask Grant about security and access before accepting his briefing.
        0x144699 | 0x1446a3 | 0x1446a6 | 0x144697 | 0x1446a8 | 0x14469d
            if active(v, PROTECTION, 10) =>
        {
            23
        }
        0x1446a7 | 0x1446a2 if active(v, PROTECTION, 10) => 21,
        0x14469a if v.rpg.completed_objectives.contains(&(PROTECTION, 10)) => 23,
        0x14469f if active(v, PROTECTION, 15) => 23,
        0x137ac7 | 0x137ac6 | 0x13b3d7 if active(v, PROTECTION, 60) => 25,
        _ => 0,
    }
}

pub(super) fn goal(v: &View<'_>, q: &QuestRecord) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    if !duty(v, q) {
        return Ok(None);
    }
    let Some(step) = task(v) else { return Ok(None) };
    let o = v.esm.quests[&PROTECTION]
        .objectives
        .iter()
        .find(|o| o.index == step)
        .ok_or("Missing protection objective")?;
    let eligible = v.rpg.eligible_quest_targets(v.esm, o, w.scene.cell_form_id);
    let approach = |id| target(v, id, false, false).map(|(goal, _)| (id, goal));
    if step != 20 && eligible.contains(&GRANT) {
        if step == 60 && mission(v, "iVertibirdBombActive")? == 2 {
            if let Some(exit) = ladder(v, false)? {
                return Ok(Some(exit));
            }
            if get_quest_var(v.esm, v.rpg, SPEECH, "iKimballStage").unwrap_or(0.) < 2. {
                // Ranger Grant's `GREETING` (`0x1401E5`: "Come back in a minute") blocks
                // bomb reports until Colonel Moore reaches the podium and sets `iKimballStage = 2`.
                if let Some(rt) = w
                    .runtimes
                    .iter()
                    .find(|rt| rt.form_id == GRANT && rt.is_alive_active())
                {
                    let dest = if super::dist(w.player.foot_pos, rt.pos) > 220.0 {
                        rt.pos
                    } else {
                        w.player.foot_pos
                    };
                    return Ok(Some((GRANT, Goal::Reach(dest))));
                }
            }
        }
        if q.edid == "VMQYesMan03"
            && step == 10
            && !w.scene.is_interior
            && w.world_edid == "Lucky38World"
        {
            return lucky38::elevator(v, lucky38::Floor::Casino);
        }
        if step == 10 && w.scene.cell_form_id == Some(0x10d512) {
            return Ok(approach(0x112078));
        }
        // The upper double door leads straight to the observation deck. The
        // ground-floor public door exits below, on the far side of a wall.
        if step == 15 && w.scene.doors.iter().any(|d| d.form_id == OUTSIDE) {
            return Ok(approach(OUTSIDE));
        }
        if step == 10 && w.scene.is_interior {
            for id in [0x133175, 0x130de1] {
                if w.scene.doors.iter().any(|d| d.form_id == id) {
                    return Ok(approach(id));
                }
            }
        }
        if step == 15
            && !w.scene.is_interior
            && !w
                .runtimes
                .iter()
                .any(|rt| rt.form_id == GRANT && rt.is_alive_active())
        {
            // Wait on the landing for the briefing officer to cross his portal.
            return Ok(Some((GRANT, Goal::Reach(w.player.foot_pos))));
        }
        if step == 10
            && mission(v, "iGrahamLocation")? == 1
            && get_quest_var(v.esm, v.rpg, DIALOGUE, "iGrahamDialogStage") == Some(0.)
        {
            if let Some(rt) = w
                .runtimes
                .iter()
                .find(|rt| rt.form_id == GRANT && rt.is_alive_active())
            {
                // VHDGrahamKimballDialoguePackage (0x139A7A) fires at 150u from
                // Grant's office marker; stopping at ACTOR_INTERACT_REACH (~215u)
                // and pressing A only opens his placeholder greeting.
                let dest = if super::dist(w.player.foot_pos, rt.pos) > 100.0 {
                    rt.pos
                } else {
                    w.player.foot_pos
                };
                return Ok(Some((GRANT, Goal::Reach(dest))));
            }
        }
        return Ok(approach(GRANT));
    }
    if step == 20 && eligible.contains(&PODIUM) {
        if mission(v, "iVertibirdBombActive")? == 1 && can_search(v) {
            if mission(v, "bRoofAccess")? == 1 {
                if let Some(entry) = ladder(v, true)? {
                    return Ok(Some(entry));
                }
                return Ok(approach(AIRCRAFT));
            }
            if request_access(v) {
                if let Some(guard @ (_, Goal::Actor(_))) = approach(JENSEN) {
                    return Ok(Some(guard));
                }
            }
        }
        let podium_pos = w
            .scene
            .markers
            .iter()
            .find(|m| m.form_id == PODIUM)
            .map(|m| m.pos)
            .or_else(|| {
                v.esm
                    .persistent_positions
                    .get(&PODIUM)
                    .copied()
                    .map(super::super::Vec3::from_array)
            });
        if podium_pos.is_some_and(|p| super::dist(w.player.foot_pos, p) < 200.0) {
            // Stand clear of President Kimball's actor capsule once near the podium.
            return Ok(Some((PODIUM, Goal::Reach(w.player.foot_pos))));
        }
        return Ok(approach(PODIUM));
    }
    Ok(None)
}

fn request_access(v: &View<'_>) -> bool {
    get_quest_var(v.esm, v.rpg, PROTECTION, "bRoofAccess") == Some(0.)
        && v.rpg.skill(crate::Skill::Speech) >= 50
        && can_search(v)
}

// The exterior ladder connects two XTEL doors in the same worldspace.
// Only use the end leading to the other level. The player still has to
// reach its prompt and the door script controls the transition.
fn crossing(foot: f32, deck: f32, roof: f32, climbing: bool) -> Option<u32> {
    if roof - deck <= openbryo_world::physics::PLAYER_STAND_HEIGHT {
        return None;
    }
    match (climbing, foot > (deck + roof) * 0.5) {
        (true, false) => Some(LADDER_UP),
        (false, true) => Some(LADDER_DOWN),
        _ => None,
    }
}

fn ladder(v: &View<'_>, climbing: bool) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let end = |from, to| {
        w.scene
            .doors
            .iter()
            .enumerate()
            .find(|(_, d)| d.form_id == from && d.dest_door_ref_id == to)
    };
    let (Some(up), Some(down)) = (end(LADDER_UP, LADDER_DOWN), end(LADDER_DOWN, LADDER_UP)) else {
        return Ok(None);
    };
    let Some(id) = crossing(
        w.player.foot_pos.z,
        down.1.dest_pos.z,
        up.1.dest_pos.z,
        climbing,
    ) else {
        return Ok(None);
    };
    let (i, door) = if id == LADDER_UP { up } else { down };
    if !v.rpg.is_ref_enabled(v.esm, id) || v.rpg.effective_lock(id, door.lock).is_some() {
        return Err(format!("Unavailable observation deck ladder {id:08X}"));
    }
    Ok(Some((id, Goal::Door(i))))
}

#[test]
fn the_observation_deck_ladder_is_used_once_in_each_direction() {
    let ladder = |foot, climb| crossing(foot, 4806., 5100., climb);
    assert_eq!(ladder(4801., true), Some(LADDER_UP));
    assert_eq!(ladder(5100., true), None);
    assert_eq!(ladder(5100., false), Some(LADDER_DOWN));
    assert_eq!(ladder(4806., false), None);
    assert_eq!(crossing(4806., 4806., 4806., true), None);
}

fn can_search(v: &View<'_>) -> bool {
    v.rpg.skill(crate::Skill::Repair) >= 50 || v.rpg.skill(crate::Skill::Explosives) >= 50
}

pub(in super::super) fn holster(v: &View<'_>, q: &QuestRecord) -> bool {
    duty(v, q)
        && v.rpg.quest_stage(PROTECTION) == 10
        && v.rpg.equipped_weapon.is_some()
        && !v.rpg.weapon_holstered
        && v.world.is_some_and(|w| {
            !w.director.player_controls.fighting_disabled
                && openbryo_formats::location::ReferenceLocation::at(
                    Some(v.esm),
                    w.scene.cell_form_id,
                    None,
                    None,
                )
                .in_cell(Some(v.esm), 0x134ff5)
                    == Some(true)
        })
}

pub(in super::super) fn prompt(
    v: &View<'_>,
    q: &QuestRecord,
    rid: u32,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    if rid != AIRCRAFT
        || !duty(v, q)
        || !active(v, PROTECTION, 20)
        || !can_search(v)
        || mission(v, "iVertibirdBombActive")? != 1
        || !v
            .world
            .is_some_and(|w| w.scene.activators.iter().any(|a| a.form_id == rid))
    {
        return Ok(None);
    }
    let message = v
        .esm
        .messages
        .get(&SEARCH)
        .ok_or("Missing aircraft search prompt")?;
    if !m.matches_record(message) {
        return Ok(None);
    }
    let choice =
        lucky38::offered_floor(m, &message.buttons, 1).ok_or("No offered aircraft inspection")?;
    Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)))
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    use openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED;
    let p = &esm.quests[&PROTECTION];
    assert_eq!(p.edid, "VMQ03a");
    for (step, who) in [(10, GRANT), (15, GRANT), (20, PODIUM), (60, GRANT)] {
        assert!(p
            .objectives
            .iter()
            .any(|o| o.index == step && o.target_refs.contains(&who)));
    }
    for (name, step) in [("VMQ05", 60), ("VMQHouse6", 70), ("VMQYesMan03", 75)] {
        let q = esm.find_quest_by_edid(name).unwrap();
        assert!(q
            .objectives
            .iter()
            .any(|o| o.index == step && o.target_refs.contains(&GRANT)));
    }
    let db = esm.dialogue();
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    for (from, to) in [
        (0x1384c2, 0x144699),
        (0x144699, 0x1446a6),
        (0x1446a6, 0x144697),
        (0x144697, 0x14469d),
        (0x14469d, 0x1446a7),
        (0x14469c, 0x14469a),
        (0x142db4, 0x142db5),
        (0x136db9, 0x136dc1),
        (0x136dc1, 0x136db5),
    ] {
        assert!(
            info(from).linked_topics.contains(&info(to).dial_id),
            "Missing security briefing link {from:08X} to {to:08X}"
        );
    }
    assert!(esm.packages.contains_key(&GRANT_PACKAGE));
    let permission = info(0x142db5);
    assert_eq!(
        permission.speaker_id,
        Some(esm.persistent_actors[&JENSEN].base_id)
    );
    assert!(permission.conditions.iter().any(|c| {
        c.func_id == openbryo_formats::esm::CTDA_GET_ACTOR_VALUE
            && c.param1 == crate::Skill::Speech.av_index()
            && c.run_on == 1
            && c.cmp_op() == 3
            && c.comp_val == 50.
    }));
    for (from, to) in [(LADDER_UP, LADDER_DOWN), (LADDER_DOWN, LADDER_UP)] {
        let door = esm
            .door_portals
            .iter()
            .find(|p| p.door_ref_id == from)
            .unwrap();
        assert_eq!(door.dest_door_ref_id, to);
        assert_eq!(
            crossing(door.source_pos[2], 4806., 5100., from == LADDER_UP),
            Some(from)
        );
    }
    let script = esm.resolve_object_script(0x130c72).unwrap();
    assert!(esm.scripts[&script].refs.contains(&SEARCH));
    assert_eq!(esm.messages[&SEARCH].buttons.len(), 2);
    for (q, name) in [
        (DIALOGUE, "iGrahamDialogStage"),
        (PROTECTION, "iGrahamLocation"),
        (PROTECTION, "bRoofAccess"),
        (PROTECTION, "iCaptainGrahamDialogStage"),
        (PROTECTION, "iVertibirdBombActive"),
        (PROTECTION, "iLegionSniperReported"),
        (PROTECTION, "iKimballFlee"),
        (SPEECH, "iKimballStage"),
        (TIMER, "nEvent"),
    ] {
        assert!(
            esm.scripts[&esm.quests[&q].script_id.unwrap()]
                .find_var_index(name)
                .is_some(),
            "missing visit state {name}"
        );
    }
    assert!(esm
        .door_portals
        .iter()
        .any(|p| p.door_ref_id == OUTSIDE && p.dest_door_ref_id == 0x13155e));
    let mut reports = [false; 3];
    let mut stop = false;
    for result in p
        .stages
        .iter()
        .filter(|s| s.index == 100)
        .flat_map(|s| s.result_scripts())
    {
        super::super::dialogue::effects(result, |op, q, n| {
            for (i, (quest, objective)) in [(0x136166, 65), (0x14788a, 72), (0x15827d, 80)]
                .into_iter()
                .enumerate()
            {
                reports[i] |=
                    op == FN_SET_OBJECTIVE_DISPLAYED && q == quest && n == Some(objective);
            }
        });
        stop |= result.refs.contains(&PROTECTION)
            && openbryo_world::script::scda_calls_function(
                &result.bytecode,
                openbryo_world::script::FN_STOP_QUEST,
            );
    }
    assert!(reports.into_iter().all(|yes| yes) && stop);
}
