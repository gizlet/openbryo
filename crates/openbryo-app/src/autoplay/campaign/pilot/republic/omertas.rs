//! Liza's lead starts How Little We Know. The main objective stays open
//! while the receptionist and Cachino give more specific directions.
use super::{active, target, Goal, View};

mod checkroom;
mod contract;

const RECEPTION: u32 = 0x0012_7954;
const CACHINO: u32 = 0x0011_118d;
const ROOM: u32 = 0x0010_f972;
const KEY: u32 = 0x0011_c54a;
const ELEVATOR: u32 = 0x0010_d6ac;
const PRICE: u32 = 300;
const FEE: u32 = 50;
const ACCEPT_PAYMENT: u32 = 0x0014_ed4c;
pub(in super::super) const DESK: u32 = 0x0011_122c;
pub(in super::super) const LEDGER: u32 = 0x000f_a299;
const VMS21: u32 = 0x0011_0a63;
const VMS46: u32 = 0x0014_0c3b;

fn has_ledger(v: &View<'_>) -> bool {
    v.rpg.has_note(v.esm, LEDGER)
}

pub(in super::super) fn at_desk(v: &View<'_>) -> bool {
    active(v, VMS21, 20)
        && !has_ledger(v)
        && v.world.is_some_and(|w| {
            w.scene
                .swing_doors
                .iter()
                .any(|d| d.refr_form_id == ROOM && d.is_open)
                && w.scene.containers.iter().any(|c| c.form_id == DESK)
        })
}

// Jack's two separate Science lessons pay 50 caps each. Let the timed
// lesson finish and wait for his actual fee offer after each one.
pub(in super::super) fn offer(v: &View<'_>, speaker: u32, info: u32) -> u8 {
    if speaker == super::JACK && active(v, 0x0014_0c3a, 30) && v.rpg.caps < PRICE {
        let learned = active(v, VMS46, 60);
        return match info {
            0x146f05 if !learned => 23, // Ask for work.
            0x146f0c if learned => 23,  // Offer to teach Jack.
            0x146f0d | 0x146f18 if learned && !v.rpg.said_infos.contains(&info) => 23,
            ACCEPT_PAYMENT if learned => 23,
            _ => 0,
        };
    }
    match (speaker, info) {
        (RECEPTION, 0x154485 | 0x11c545 | 0x154483 | 0x11c542)
            if active(v, VMS21, 20) && v.rpg.caps >= PRICE && v.rpg.item_count(KEY) == 0 =>
        {
            24
        }
        (CACHINO, 0x115e74 | 0x1164ac | 0x115e75 | 0x115e76) if has_ledger(v) => 24,
        (CACHINO, 0x1164ad | 0x1164aa) if v.rpg.completed_objectives.contains(&(VMS21, 30)) => 18,
        _ => contract::offer(v, speaker, info),
    }
}

// Cachino's second, differently worded offer is linked back onto the same
// DIAL as his one-time question. He only gets the ledger on that reply.
pub(in super::super) fn counteroffer(
    v: &View<'_>,
    speaker: u32,
    previous: Option<u32>,
    next: Option<u32>,
) -> bool {
    speaker == CACHINO
        && previous == Some(0x115e75)
        && next == Some(0x115e76)
        && has_ledger(v)
        && v.rpg.said_infos.contains(&0x115e75)
}

#[derive(Default)]
pub(in super::super) struct Investigation {
    last: Option<Sample>,
    checkroom: checkroom::Checkroom,
}

impl Investigation {
    pub(super) fn waiting_for_fee(&self) -> bool {
        self.last.as_ref().is_some_and(|i| i.fee_due.is_some())
    }
}

#[derive(PartialEq)]
struct Sample {
    lessons: u8,
    caps: u32,
    fee_due: Option<u32>,
    task: Option<i32>,
    stage: u16,
    contract: [u8; 4],
    stored: usize,
    key: u32,
    open: Option<bool>,
    ledger: u32,
    note: bool,
    dialogue: Option<u32>,
}

// The timer re-enables movement just before Jack approaches with the fee.
// A fresh A press in that gap opens normal conversation and overlaps jobs.
fn lesson_fee(previous: Option<u32>, taught: bool, caps: u32, info: Option<u32>) -> Option<u32> {
    match previous {
        Some(expected) if info == Some(ACCEPT_PAYMENT) && caps == expected => None,
        None if taught => Some(caps.saturating_add(FEE)),
        _ => previous,
    }
}

#[test]
fn a_second_lesson_waits_for_the_actual_fee() {
    let due = lesson_fee(None, true, 200, None);
    assert_eq!(due, Some(250));
    assert_eq!(lesson_fee(due, false, 200, Some(0x146f16)), due);
    assert_eq!(lesson_fee(due, false, 250, None), due);
    assert_eq!(lesson_fee(due, false, 250, Some(ACCEPT_PAYMENT)), None);
    assert_eq!(lesson_fee(None, true, 250, None), Some(PRICE));
}

pub(in super::super) fn observe(
    v: &View<'_>,
    frame: u64,
    visit: &mut Investigation,
) -> Result<(), String> {
    let Some(w) = v.world else { return Ok(()) };
    let last = &mut visit.last;
    let q = v
        .esm
        .quests
        .get(&VMS21)
        .ok_or("Missing How Little We Know")?;
    let lessons = openbryo_world::script::get_quest_var(v.esm, v.rpg, VMS46, "NumRecipesTaught")
        .ok_or("Missing VMS46 lesson count")? as u8;
    let dialogue = match v.overlay {
        crate::AppOverlay::Dialogue(d)
            if matches!(
                d.speaker_ref_id,
                super::JACK
                    | 0x117e7a
                    | 0x127956
                    | RECEPTION
                    | CACHINO
                    | contract::TROIKE
                    | contract::SAL
            ) =>
        {
            d.current_info_id
        }
        _ => None,
    };
    let sample = Sample {
        lessons,
        fee_due: lesson_fee(
            last.as_ref().and_then(|old| old.fee_due),
            last.as_ref().is_some_and(|old| lessons > old.lessons),
            v.rpg.caps,
            dialogue,
        ),
        caps: v.rpg.caps,
        task: contract::TASKS
            .iter()
            .map(|&(o, _)| o)
            .chain(q.objectives.iter().map(|o| o.index))
            .find(|&i| active(v, VMS21, i)),
        contract: contract::progress(v)?,
        stored: visit.checkroom.observe(v, frame)?,
        stage: v.rpg.quest_stage(VMS21),
        key: v.rpg.item_count(KEY),
        open: w
            .scene
            .swing_doors
            .iter()
            .find(|d| d.refr_form_id == ROOM)
            .map(|d| d.is_open),
        ledger: v.rpg.item_count(LEDGER),
        note: has_ledger(v),
        dialogue,
    };
    if last.as_ref() != Some(&sample) {
        println!("[omertas] f={frame} cell={} lessons={} caps={} stage={} task={:?} key={} open={:?} ledger={} note={} info={:X?} contract/help,placements,ready,sitting={:?} stored={} fee_due={:?}", w.current_cell, sample.lessons, sample.caps, sample.stage, sample.task, sample.key, sample.open, sample.ledger, sample.note, sample.dialogue, sample.contract, sample.stored, sample.fee_due);
        *last = Some(sample);
    }
    Ok(())
}

// On the walk from Sal, the nearest lower-floor door alternates between
// the north stairs and the far lift. The lobby lift also offers Brimstone.
// Keep the normal route to Troike on the first trip and once on his floor.
fn contract_route(step: i32, next: (u32, Goal), lobby: Option<usize>) -> (u32, Goal) {
    match (step, next, lobby) {
        (55, (contract::TROIKE, Goal::Door(_)), Some(i)) => (ELEVATOR, Goal::Door(i)),
        _ => next,
    }
}

#[test]
fn only_the_return_from_sal_uses_the_lobby_lift() {
    let lift = (ELEVATOR, Goal::Door(3));
    for i in [2, 5] {
        let next = (contract::TROIKE, Goal::Door(i));
        assert_eq!(contract_route(55, next, Some(3)), lift);
        assert_eq!(contract_route(32, next, Some(3)), next);
        assert_eq!(contract_route(55, next, None), next);
    }
    let local = (contract::TROIKE, Goal::Actor(8));
    assert_eq!(contract_route(55, local, Some(3)), local);
    let sal = (contract::SAL, Goal::Door(1));
    assert_eq!(contract_route(51, sal, Some(3)), sal);
}

pub(in super::super) fn goal(v: &View<'_>) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let q = v
        .esm
        .find_quest_by_edid("VMS21")
        .ok_or("Missing How Little We Know")?;
    if v.rpg.failed_quests.contains(&q.form_id) {
        return Err("Gomorrah investigation failed".into());
    }
    let approach = |rid| target(v, rid, false, false).map(|(g, _)| (rid, g));
    if active(v, q.form_id, 20) {
        if has_ledger(v) {
            // The active quest and Cachino's own script both check GetHasNote.
            return Ok(Some((LEDGER, Goal::Reach(w.player.foot_pos))));
        }
        if v.rpg.item_count(KEY) == 0 {
            if v.rpg.caps < PRICE {
                return Err(format!(
                    "Need {PRICE} caps for Cachino's room key, have {}",
                    v.rpg.caps
                ));
            }
            return Ok(approach(RECEPTION));
        }
        if let Some(door) = w.scene.swing_doors.iter().find(|d| d.refr_form_id == ROOM) {
            if !door.is_open {
                return Ok(approach(ROOM));
            }
            let desk = w
                .scene
                .containers
                .iter()
                .find(|c| c.form_id == DESK)
                .ok_or("Cachino's desk is missing")?;
            if !desk
                .initial_items
                .iter()
                .any(|&(id, count)| id == LEDGER && count != 0)
            {
                return Err("Cachino's desk has no journal in the loaded scene".into());
            }
            return Ok(approach(DESK));
        }
        return Ok(approach(ELEVATOR));
    }
    for (index, who) in contract::TASKS.iter().copied().chain([
        (31, CACHINO),
        (30, CACHINO),
        (10, CACHINO),
        (1, RECEPTION),
    ]) {
        if !active(v, q.form_id, index) {
            continue;
        }
        let step = q
            .objectives
            .iter()
            .find(|o| o.index == index)
            .ok_or("Missing Gomorrah objective")?;
        if index == 57 {
            return contract::storage(v, step);
        }
        if !v
            .rpg
            .eligible_quest_targets(v.esm, step, w.scene.cell_form_id)
            .contains(&who)
        {
            return Err(format!(
                "VMS21 task {index} has no eligible marker for {who:08X}"
            ));
        }
        if index == 66 {
            return contract::meeting(v);
        }
        return Ok(approach(who).map(|next| {
            let lobby = w.scene.doors.iter().position(|d| {
                d.form_id == ELEVATOR
                    && v.rpg.is_ref_enabled(v.esm, ELEVATOR)
                    && v.rpg
                        .effective_lock(ELEVATOR, d.lock)
                        .is_none_or(|l| l.key_form_id.is_some_and(|key| v.rpg.item_count(key) > 0))
            });
            contract_route(index, next, lobby)
        }));
    }
    // Cachino's report closes 62 on leaving dialogue. His newly available
    // top-level question appears on the next greeting, before there is a 66.
    if v.rpg.quest_stage(VMS21) == 10
        && !v.rpg.stopped_quests.contains(&VMS21)
        && v.rpg.completed_objectives.contains(&(VMS21, 62))
        && contract::progress(v)?[2] == 1
    {
        return Ok(approach(CACHINO).filter(|(_, goal)| matches!(goal, Goal::Actor(_))));
    }
    Ok(None)
}

pub(in super::super) fn priority(topic: &str) -> u8 {
    match topic {
        "vFreeformTheStreet02VMS21LizaTopic003"
        | "vDialogueGomorrahGenericvGOMEntranceGuardTopic000"
        | "vDialogueGomorrahvGOMReceptionistTopic004"
        | "vDialogueGomorrahvGOMReceptionistTopic010"
        | "vDialogueGomorrahVMS21CachinoTopic001"
        | "vDialogueGomorrahVMS21CachinoTopic003" => 15,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    contract::check(esm);
    let story = esm.find_quest_by_edid("VMQ05").unwrap();
    let side = esm.find_quest_by_edid("VMS21").unwrap();
    assert_eq!(side.form_id, VMS21);
    assert!(esm.notes.contains_key(&LEDGER));
    for (q, index, who) in [
        (story, 27, 0x117e7a),
        (story, 27, super::travel::STRIP_GATE),
        (side, 1, RECEPTION),
        (side, 10, CACHINO),
        (side, 20, ROOM),
        (side, 30, CACHINO),
        (side, 31, CACHINO),
        (&esm.quests[&VMS46], 60, super::JACK),
    ] {
        assert!(q
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&who)));
    }
    let db = esm.dialogue();
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    for id in [0x146f0d, 0x146f18, 0x115e75] {
        assert!(info(id).is_say_once());
    }
    assert_eq!(info(0x115e75).dial_id, info(0x115e76).dial_id);
    assert!(!info(0x115e76).is_say_once());
    for id in [
        0x153817, 0x12793f, 0x153814, 0x15b8ac, 0x1537ff, 0x11339b, 0x115e71,
    ] {
        let topic = &db.topics[&info(id).dial_id];
        assert!(priority(&topic.edid) > 0, "Missing topic {}", topic.edid);
    }
    for (from, to) in [
        (0x153814, 0x1537ff),
        (0x15b8ac, 0x1537ff),
        (0x11339b, 0x115e71),
        (0x146f0c, 0x146f0d),
        (0x146f0c, 0x146f18),
        (0x146f16, 0x14ed4c),
        (0x154485, 0x154483),
        (0x11c545, 0x11c542),
        (0x115e74, 0x115e75),
        (0x115e75, 0x115e76),
    ] {
        assert!(info(from).linked_topics.contains(&info(to).dial_id));
    }
}
