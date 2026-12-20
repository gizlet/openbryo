//! The five Side Bets contacts run concurrently. Follow one visit through its
//! report before selecting the next. Only Pearl's actual pledge is reported as
//! an alliance. The other groups can be left alone after genuine contact.
use super::{active, lucky38::Floor, View};
use openbryo_formats::esm::DialogueInfo;
use openbryo_world::script::get_quest_var;

pub(super) const STORY: u32 = 0x157322;
const MOBILE: u32 = 0x1164fa;
const MAINFRAME: u32 = 0x16a21e;
const FINISH: u32 = 0x15827d;
const GROUPS: u32 = 0x157c0e;
const ULTRA_LUXE: u32 = 0x10d2c6;

// Nellis' optional objective 28 remains with the recruitment controller.
// A conversation with either White Glove leader can leave 82 or 83 open.
pub(super) const ORDER: &[i32] = &[22, 62, 84, 42, 102, 60, 81, 80, 40, 100];

pub(super) fn report(index: i32) -> bool {
    matches!(index, 22 | 42 | 62 | 84 | 102)
}

pub(super) fn destination(v: &View<'_>, id: u32, index: i32) -> Option<Floor> {
    if !active(v, id, index)
        || v.rpg.failed_quests.contains(&id)
        || v.rpg.stopped_quests.contains(&id)
    {
        return None;
    }
    match (id, index) {
        (STORY, 20) if super::nellis::recruiting(v, &v.esm.quests[&id]) => Some(Floor::Casino),
        (STORY, 40 | 60 | 80 | 81 | 100) => Some(Floor::Casino),
        (STORY, i) if report(i) => Some(Floor::Penthouse),
        (FINISH, 90) => Some(Floor::Penthouse),
        _ => None,
    }
}

// Confirm both sides of the handoff. In particular, GetTalkedToPC for the
// entrance guard is distinct from the receptionist pointed at by QOBJ 60.
fn answer(v: &View<'_>, task: i32) -> Option<u32> {
    let done = |i| v.rpg.completed_objectives.contains(&(STORY, i));
    let var = |quest, name| get_quest_var(v.esm, v.rpg, quest, name);
    match task {
        22 if done(20) && v.rpg.get_global(v.esm, 0x132f38) == 1. => Some(0x157c20),
        42 if done(40) && var(STORY, "VisitedRedRock") == Some(1.) => Some(0x157c21),
        62 if done(60)
            && v.esm.persistent_actors.get(&0x127956).is_some_and(|guard| {
                v.rpg.talked_to_npcs.contains(&guard.base_id)
                    || v.rpg.talked_to_npcs.contains(&guard.ref_id)
            }) =>
        {
            Some(0x157c18)
        }
        84 if done(80) && done(81) => match (
            var(ULTRA_LUXE, "SpokeToMarjorie"),
            var(ULTRA_LUXE, "SpokeToMortimer"),
        ) {
            (Some(1.), Some(0.)) => Some(0x16aee5),
            (Some(0.), Some(1.)) => Some(0x16aee6),
            (Some(1.), Some(1.)) => Some(0x157c32),
            _ => None,
        },
        102 if done(100) && var(0xe327c, "MetWithBrotherhood") == Some(1.) => Some(0x157c19),
        _ => None,
    }
}

pub(super) fn priority(v: &View<'_>, quest: u32, speaker: u32, info: &DialogueInfo) -> Option<u8> {
    if !matches!(speaker, MOBILE | MAINFRAME) {
        return Some(0);
    }
    if quest == FINISH
        && speaker == MAINFRAME
        && v.rpg.get_global(v.esm, 0x126d9e) == 1.
        && !active(v, quest, 75)
        && !super::substation::guard_running(v)
        && (active(v, quest, 90) || v.rpg.completed_objectives.contains(&(quest, 90)))
    {
        return Some(match info.form_id {
            0x158a39 | 0x158a3d | 0x172936 | 0x160723
                if v.rpg.get_global(v.esm, 0x132f3c) == 1. =>
            {
                29
            }
            _ => 0,
        });
    }
    if quest != STORY {
        return Some(0);
    }
    let wanted = ORDER
        .iter()
        .copied()
        .find(|&i| report(i) && active(v, STORY, i))
        .and_then(|task| answer(v, task));
    if wanted == Some(info.form_id) {
        return Some(29);
    }
    if info.dial_id == GROUPS && wanted.is_some() && !info.linked_topics.is_empty() {
        return Some(28);
    }
    // Several mutually exclusive answers complete every objective for the
    // group, including its hostile alternative. Do not guess from that list.
    let mut resolves = false;
    for script in info.result_scripts.iter().chain(&info.end_scripts) {
        super::dialogue::effects(script, |op, id, n| {
            resolves |= id == STORY
                && op == openbryo_world::script::FN_SET_OBJECTIVE_COMPLETED
                && n.is_some_and(report);
        });
    }
    (!resolves).then_some(0)
}

#[test]
fn side_bets_reports_precede_optional_visits() {
    let select = |live: &[i32]| ORDER.iter().copied().find(|i| live.contains(i));
    assert_eq!(select(&[40, 60, 80, 100, 22]), Some(22));
    assert_eq!(select(&[40, 62, 80, 100]), Some(62));
    assert_eq!(select(&[40, 81, 100]), Some(81));
    assert_eq!(select(&[40, 83, 84, 100]), Some(84));
    assert_eq!(select(&[100, 42]), Some(42));
    assert_eq!(select(&[101, 102, 103]), Some(102));
    assert_eq!(select(&[24, 28, 82, 83, 103]), None);
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let quest = &esm.quests[&STORY];
    assert_eq!(quest.edid, "VMQYesMan02");
    for (q, name) in [
        (STORY, "VisitedRedRock"),
        (ULTRA_LUXE, "SpokeToMarjorie"),
        (ULTRA_LUXE, "SpokeToMortimer"),
        (0xe327c, "MetWithBrotherhood"),
    ] {
        assert!(super::super::variable(esm, q, name).is_ok());
    }
    let db = esm.dialogue();
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    let groups = info(0x157c3f);
    assert_eq!(groups.dial_id, GROUPS);
    for (task, id) in [
        (22, 0x157c20),
        (42, 0x157c21),
        (62, 0x157c18),
        (84, 0x16aee5),
        (84, 0x16aee6),
        (84, 0x157c32),
        (102, 0x157c19),
    ] {
        let o = quest.objectives.iter().find(|o| o.index == task).unwrap();
        assert!(o.target_refs.contains(&MOBILE) && o.target_refs.contains(&MAINFRAME));
        let reply = info(id);
        assert!(groups.linked_topics.contains(&reply.dial_id));
        let mut completes = false;
        for s in reply.result_scripts.iter().chain(&reply.end_scripts) {
            super::dialogue::effects(s, |op, q, n| {
                completes |= q == STORY
                    && op == openbryo_world::script::FN_SET_OBJECTIVE_COMPLETED
                    && n == Some(task);
            });
        }
        assert!(completes, "missing Side Bets result {id:08X}");
    }
    assert!(info(0x157c18)
        .conditions
        .iter()
        .any(|c| c.reference == 0x127956));
    assert!(info(0x158a3d)
        .linked_topics
        .contains(&info(0x160723).dial_id));
    assert!(info(0x172936)
        .linked_topics
        .contains(&info(0x160723).dial_id));
}
