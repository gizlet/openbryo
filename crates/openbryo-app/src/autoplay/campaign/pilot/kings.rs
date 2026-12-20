//! Ask about a diplomatic solution before approaching the King. The initial
//! objective also marks Pacer, who offers no way to request a ceasefire.
use super::{active, target, Goal, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};

const KING: u32 = 0x0010_d8e0;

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
    if candidates.contains(&KING) {
        return target(v, KING, false, false).map(|(g, _)| (KING, g));
    }
    None
}

pub(super) fn priority(topic: &str) -> u8 {
    // Prefer asking the King for peace, then seeking Hsu's offer of supplies
    // if he declines. The linked answers include an ultimatum and a threat.
    match topic {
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
    assert!(info(0x1563f5).follow_up_infos.contains(&0x1563f6));
    assert!(info(0x12059a).follow_up_infos.contains(&0x1374a3));
    assert_eq!(priority(&db.topics[&info(0x1563f3).dial_id].edid), 0);
}
