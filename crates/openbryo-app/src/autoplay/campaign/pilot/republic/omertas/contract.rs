//! Cash in the ledger with Cachino, negotiate Troike's release, and take
//! responsibility for his assignment while How Little We Know is active.
use super::{active, target, Goal, View, CACHINO, VMS21};
use openbryo_formats::esm::QuestObjective;
use openbryo_world::script::get_quest_var;

pub(super) const TROIKE: u32 = 0x0011_267c;
pub(super) const SAL: u32 = 0x0011_267a;
const BARREL: u32 = 0x0011_bc86;
const DEVICE: u32 = 0x0012_5f45;
const KIT: u32 = 0x0011_bc7e;
const DOOR_KEY: u32 = 0x0011_ab0b;
const OFFICE: u32 = 0x0011_c237;
const COUCH: u32 = 0x0011_7dab;

// Tasks 32 and 33 coexist. Troike's contract is a prerequisite for his
// assistance. The game closes the other leads when Cachino calls the meeting.
pub(super) const TASKS: &[(i32, u32)] = &[
    (66, CACHINO),
    (62, CACHINO),
    (57, DEVICE),
    (55, TROIKE),
    (51, SAL),
    (32, TROIKE),
];

pub(super) fn offer(v: &View<'_>, speaker: u32, info: u32) -> u8 {
    match (speaker, info) {
        (TROIKE, 0x116f03 | 0x119453 | 0x119451)
            if active(v, VMS21, 32)
                && !active(v, VMS21, 51)
                && !v.rpg.completed_objectives.contains(&(VMS21, 55)) =>
        {
            19
        }
        (SAL, 0x119452 | 0x11bc6f | 0x11bc70) if active(v, VMS21, 51) => 21,
        (TROIKE, 0x11bc75) if active(v, VMS21, 55) => 22,
        (TROIKE, 0x119458 | 0x11a980 | 0x11a981 | 0x11a97d) if active(v, VMS21, 32) => 20,
        (TROIKE, 0x11a97b) if active(v, VMS21, 57) => 20,
        (CACHINO, 0x11bc73) if active(v, VMS21, 62) => 21,
        // His Speech response assigns Cachino's role in its End script.
        // Ask the linked follow-up before agreeing to the meeting. The
        // first menu still offers the version where the courier acts alone.
        (CACHINO, 0x11c21e)
            if v.rpg.completed_objectives.contains(&(VMS21, 62))
                && matches!(v.overlay, crate::AppOverlay::Dialogue(s)
                    if s.current_info_id == Some(0x11c222)) =>
        {
            23
        }
        (CACHINO, 0x11bc69 | 0x11c21f | 0x11c222 | 0x11c22a)
            if v.rpg.completed_objectives.contains(&(VMS21, 62)) && !active(v, VMS21, 66) =>
        {
            21
        }
        (SAL, 0x11c543) if active(v, VMS21, 66) => 21,
        _ => 0,
    }
}

pub(super) fn progress(v: &View<'_>) -> Result<[u8; 4], String> {
    let var = |name| {
        get_quest_var(v.esm, v.rpg, VMS21, name)
            .map(|n| n as u8)
            .ok_or_else(|| format!("Missing VMS21.{name}"))
    };
    Ok([
        var("iTroikeHelp")?,
        var("iThermiteCount")?,
        var("iBossesReady")?,
        var("iPlayerSitting")?,
    ])
}

pub(super) fn storage(v: &View<'_>, step: &QuestObjective) -> Result<Option<(u32, Goal)>, String> {
    let w = v.world.ok_or("Missing Gomorrah lower level")?;
    let eligible = v
        .rpg
        .eligible_quest_targets(v.esm, step, w.scene.cell_form_id);
    let count = progress(v)?[1];
    if count == 4
        && v.rpg.item_count(KIT) == 0
        && eligible.contains(&DEVICE)
        && !v.rpg.destroyed_refs.contains(&DEVICE)
    {
        return Ok(target(v, DEVICE, false, false).map(|(g, _)| (DEVICE, g)));
    }
    if count >= 4 || v.rpg.item_count(KIT) != 1 || v.rpg.item_count(DOOR_KEY) == 0 {
        return Err(format!(
            "Unexpected storage assignment after {count} placements, marks={eligible:X?}"
        ));
    }
    // The QSTAs mark initially disabled effects. The interactable barrels
    // reference each effect via XLKR. Require the actual prompt for each one.
    let next = w
        .scene
        .activators
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            a.base_id == BARREL
                && !v.rpg.destroyed_refs.contains(&a.form_id)
                && v.rpg.is_ref_enabled(v.esm, a.form_id)
                && w.scene.markers.iter().any(|m| {
                    m.form_id == a.form_id
                        && m.linked_ref_id.is_some_and(|link| eligible.contains(&link))
                })
        })
        .min_by(|(_, a), (_, b)| {
            let distance = |p: crate::Vec3| p.sub(w.player.foot_pos).length();
            distance(a.pos).total_cmp(&distance(b.pos))
        });
    Ok(next.map(|(i, a)| (a.form_id, Goal::Activator(i))))
}

pub(super) fn meeting(v: &View<'_>) -> Result<Option<(u32, Goal)>, String> {
    let w = v.world.ok_or("Missing Gomorrah office")?;
    let [_, _, ready, sitting] = progress(v)?;
    if let Some(door) = super::super::super::gomorrah::meeting_gate(v, ready) {
        return Ok(Some(door));
    }
    let hold = |id| Some((id, Goal::Reach(w.player.foot_pos)));
    if ready == 3 {
        if sitting != 0 || w.player.is_seated {
            return Ok(hold(COUCH));
        }
        if v.rpg.destroyed_refs.contains(&COUCH) {
            return Err("Cachino has not opened the meeting seat".into());
        }
        return Ok(w
            .scene
            .furniture
            .iter()
            .position(|f| f.form_id == COUCH)
            .map(|i| (COUCH, Goal::Furniture(i))));
    }
    let Some(room) = w.scene.triggers.iter().find(|t| t.form_id == OFFICE) else {
        return Ok(target(v, CACHINO, false, false).map(|(g, _)| (CACHINO, g)));
    };
    let slot = v
        .esm
        .scripts
        .get(&room.script_id)
        .and_then(|s| s.find_var_index("bInRoom"))
        .ok_or("Missing office trigger")?;
    if v.rpg.script_locals.get(&(OFFICE, slot)) != Some(&1.) {
        return Ok(Some((OFFICE, Goal::Reach(room.pos))));
    }
    // Let Cachino walk to his assigned place before asking about the meeting.
    let blocker = w
        .scene
        .markers
        .iter()
        .find(|m| m.form_id == 0x11c23b)
        .ok_or("Missing Cachino meeting position")?;
    if !w.runtimes.iter().any(|a| {
        a.form_id == CACHINO && a.is_alive_active() && a.pos.sub(blocker.pos).length() < 64.
    }) {
        return Ok(hold(CACHINO));
    }
    Ok(target(v, CACHINO, false, false).map(|(g, _)| (CACHINO, g)))
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let q = &esm.quests[&VMS21];
    for &(index, who) in TASKS {
        assert!(q
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&who)));
    }
    let db = esm.dialogue();
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    for (from, to) in [
        (0x116f03, 0x119453),
        (0x119453, 0x119451),
        (0x119452, 0x11bc6f),
        (0x11bc6f, 0x11bc70),
        (0x119458, 0x11a980),
        (0x11a980, 0x11a97d),
        (0x11bc69, 0x11c21f),
        (0x11c21f, 0x11c222),
        (0x11c222, 0x11c21e),
        (0x11c21e, 0x11c22a),
        (0x11c22d, 0x11c543),
    ] {
        assert!(
            info(from).linked_topics.contains(&info(to).dial_id),
            "Missing link between {from:08X} and {to:08X}"
        );
    }
    let ready = esm.scripts[&q.script_id.unwrap()]
        .find_var_index("iBossesReady")
        .unwrap();
    assert!(info(0x11bc69).conditions.iter().any(|c| {
        c.func_id == openbryo_formats::esm::CTDA_GET_QUEST_VARIABLE
            && c.param1 == VMS21
            && c.param2 == u32::from(ready)
            && c.cmp_op() == 0
            && c.comp_val == 1.
    }));
    let mut report = false;
    for script in &info(0x11bc73).end_scripts {
        super::super::super::dialogue::effects(script, |op, id, number| {
            report |= op == openbryo_world::script::FN_SET_OBJECTIVE_COMPLETED
                && id == VMS21
                && number == Some(62);
        });
    }
    assert!(report, "Cachino finishes the report in his End script");
    assert!(info(0x11c222)
        .end_scripts
        .iter()
        .any(|s| s.refs.contains(&VMS21)));
    assert_eq!(info(0x11c229).dial_id, info(0x11c22a).dial_id);
    for (reply, task) in [(0x11c229, 64), (0x11c22a, 66)] {
        let mut shown = false;
        for script in &info(reply).end_scripts {
            super::super::super::dialogue::effects(script, |op, id, number| {
                shown |= op == openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED
                    && id == VMS21
                    && number == Some(task);
            });
        }
        assert!(
            shown,
            "Meeting reply {reply:08X} must lead to objective {task}"
        );
    }
    assert!(info(0x11a97d)
        .result_scripts
        .iter()
        .chain(&info(0x11a97d).end_scripts)
        .any(|s| s.refs.contains(&KIT) && s.refs.contains(&DOOR_KEY)));
    assert!(esm.resolve_object_script(BARREL).is_some());
}
