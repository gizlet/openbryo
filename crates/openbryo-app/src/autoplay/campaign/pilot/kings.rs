//! Pacer controls admission to the stage. Ask him to open the door, then
//! approach the King about a diplomatic solution.
use super::{active, target, Goal, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};

const KING: u32 = 0x0010_d8e0;
const PACER: u32 = 0x0010_e0ce;
const STAGE_DOOR: u32 = 0x0011_14bc;
pub(super) const ADMISSION: u32 = 50;

fn needs_admission(v: &View<'_>) -> bool {
    v.world.is_some_and(|w| {
        w.scene.swing_doors.iter().any(|door| {
            door.refr_form_id == STAGE_DOOR
                && !door.is_open
                && v.rpg
                    .effective_lock(STAGE_DOOR, door.lock)
                    .is_some_and(|lock| lock.key_form_id.is_none_or(|id| v.rpg.item_count(id) == 0))
        })
    })
}

pub(super) fn goal(
    v: &View<'_>,
    q: &QuestRecord,
    o: Option<&QuestObjective>,
) -> Option<(u32, Goal)> {
    let o = o?;
    if q.edid != "VMS29" || o.index != 10 || !active(v, q.form_id, 10) {
        return None;
    }
    let candidates = v
        .rpg
        .eligible_quest_targets(v.esm, o, v.world?.scene.cell_form_id);
    if needs_admission(v) && candidates.contains(&PACER) {
        return target(v, PACER, false, false).map(|(g, _)| (PACER, g));
    }
    if candidates.contains(&KING) {
        return target(v, KING, false, false).map(|(g, _)| (KING, g));
    }
    None
}

pub(super) fn priority(topic: &str) -> u8 {
    // Prefer asking the King for peace, then seeking Hsu's offer of supplies
    // if he declines. The linked answers include an ultimatum and a threat.
    match topic {
        "VFreeformFreesideFSPacerTopic001" => 16,
        "VFreeformFreesideVFSPacerTopic006" => 18,
        "VFreeformFreesideFSPacerTopic015" => 17,
        "VMS29VStreetDennisCrockerTopic000" => 12,
        "VMS29VStreetDennisCrockerTopic002"
        | "VMS29VStreetDennisCrockerTopic005"
        | "VMS29VStreetDennisCrockerTopic013"
        | "VMS29VStreetDennisCrockerTopic049"
        | "VMS29VStreetDennisCrockerTopic050"
        | "VFreeformFreesideVFSTheKingTopic076"
        | "VMS29VStreetDennisCrockerTopic031"
        | "VMS29VStreetDennisCrockerTopic035"
        | "VMS29VStreetDennisCrockerTopic038"
        | "VMS08ColonelHsuTopic028"
        | "VMS08ColonelHsuTopic029"
        | "VMS29VFSTheKingTopic004"
        | "VMS29VStreetDennisCrockerTopic042" => 15,
        "VMS29VStreetDennisCrockerTopic003" | "VMS29VFSTheKingTopic003" => 13,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let db = esm.dialogue();
    let quest = esm.find_quest_by_edid("VMS29").unwrap();
    for (index, actor) in [
        (10, KING),
        (10, PACER),
        (41, 0x116840),
        (51, 0xeea78),
        (70, KING),
        (90, 0x116840),
    ] {
        assert!(quest
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&actor)));
    }
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    for (opening, choice) in [
        (0x10ea70, 0x11147d),
        (0x11147d, 0x111471),
        (0x10ea71, 0x11d8b3),
        (0x1205af, 0x12058b),
        (0x12058b, 0x1205ab),
        (0x1205ab, 0x12058d),
        (0x12058d, 0x120f97),
        (0x120f97, 0x120f9a),
        (0x1205b1, 0x120592),
        (0x120592, 0x1205a5),
        (0x1205a5, 0x1205a9),
        (0x1563fb, 0x1563f5),
        (0x1563fa, 0x1563f8),
        (0x1205b4, 0x12059a),
    ] {
        let id = info(choice).dial_id;
        assert!(info(opening).linked_topics.contains(&id));
        assert!(priority(&db.topics[&id].edid) > 0);
    }
    let payment = info(0x111471);
    assert!(payment.conditions.iter().any(|c| c.func_id
        == openbryo_formats::esm::CTDA_GET_ITEM_COUNT
        && c.param1 == 0xf
        && c.cmp_op() == 3
        && c.comp_val == ADMISSION as f32));
    for reply in [payment, info(0x11d8b3)] {
        assert!(reply
            .result_scripts
            .iter()
            .chain(&reply.end_scripts)
            .any(|script| script.refs.contains(&STAGE_DOOR)
                && super::scda_calls_function(
                    &script.bytecode,
                    openbryo_world::script::FN_UNLOCK
                )));
    }
    assert!(info(0x1563f5).follow_up_infos.contains(&0x1563f6));
    assert!(info(0x12059a).follow_up_infos.contains(&0x1374a3));
    assert_eq!(priority(&db.topics[&info(0x1563f3).dial_id].edid), 0);
}
