//! Liza's lead starts How Little We Know. The main objective stays open
//! while the receptionist and Cachino give more specific directions.
use super::{active, target, Goal, View};

const RECEPTION: u32 = 0x0012_7954;
const CACHINO: u32 = 0x0011_118d;

pub(super) fn goal(v: &View<'_>) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let q = v
        .esm
        .find_quest_by_edid("VMS21")
        .ok_or("Missing How Little We Know")?;
    if v.rpg.failed_quests.contains(&q.form_id) {
        return Err("Gomorrah investigation failed".into());
    }
    for (index, who) in [(10, CACHINO), (1, RECEPTION)] {
        if !active(v, q.form_id, index) {
            continue;
        }
        let step = q
            .objectives
            .iter()
            .find(|o| o.index == index)
            .ok_or("Missing Gomorrah objective")?;
        if !v
            .rpg
            .eligible_quest_targets(v.esm, step, w.scene.cell_form_id)
            .contains(&who)
        {
            return Err(format!(
                "VMS21 task {index} has no eligible marker for {who:08X}"
            ));
        }
        return Ok(target(v, who, false, false).map(|(g, _)| (who, g)));
    }
    Ok(None)
}

pub(super) fn priority(topic: &str) -> u8 {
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
    let story = esm.find_quest_by_edid("VMQ05").unwrap();
    let side = esm.find_quest_by_edid("VMS21").unwrap();
    for (q, index, who) in [
        (story, 27, 0x117e7a),
        (story, 27, super::travel::STRIP_GATE),
        (side, 1, RECEPTION),
        (side, 10, CACHINO),
    ] {
        assert!(q
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&who)));
    }
    let db = esm.dialogue();
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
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
    ] {
        assert!(info(from).linked_topics.contains(&info(to).dial_id));
    }
}
