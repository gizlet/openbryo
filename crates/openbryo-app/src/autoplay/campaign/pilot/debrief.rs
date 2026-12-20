//! Return from the bunker via Caesar's offered debrief. The active Fort
//! confiscation quest is responsible for returning the player's equipment.
use super::{active, target, Goal, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_world::script::get_quest_var;

const LEGION: u32 = 0x129d14;
const FORT: u32 = 0x11f9cf;
const CAESAR: u32 = 0x121ff0;
const TENT: u32 = 0x13d4a5;
const BACK: u32 = 0x13d4a3;
const RESULT: u32 = 0x132f3c;
const CUSTODY: u32 = 0x164762;
const LOCKER: u32 = 0x139b6b;
pub(super) const STRIP_GATE: u32 = 0x15ec3f;

fn report_matches(q: &str, result: f32) -> bool {
    match q {
        "VMQHouse1" | "VMQHouse2" | "VMQYesMan01" => result == 1.,
        "VMQ02" => result == 2.,
        _ => false,
    }
}

// The Legion's debrief still leaves work inside the tent. Wait until Caesar
// actually assigns the next trip to the Strip before taking the exit.
fn ready_to_leave(v: &View<'_>, q: &QuestRecord) -> bool {
    report_matches(&q.edid, v.rpg.get_global(v.esm, RESULT))
        && v.rpg.completed_objectives.contains(&(LEGION, 7))
        && (q.form_id != LEGION || active(v, LEGION, 10))
}

pub(super) fn goal(v: &View<'_>, q: &QuestRecord) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let rid = if w.world_edid == "TheFortWorld" && ready_to_leave(v, q) {
        BACK
    } else if !active(v, LEGION, 7) || !report_matches(&q.edid, v.rpg.get_global(v.esm, RESULT)) {
        return Ok(None);
    } else if w.world_edid == "TheFortWorld" {
        CAESAR
    } else if !w.scene.is_interior
        && w.world_edid == "WastelandNV"
        && super::travel::arrived_at_fort(v)
    {
        TENT
    } else {
        return Ok(None);
    };
    let (goal, _) = target(v, rid, false, false)
        .ok_or_else(|| format!("Fort debrief target {rid:08X} not available"))?;
    if matches!(goal, Goal::Shoot(_)) {
        return Err("Hostile Fort debrief".into());
    }
    Ok(Some((rid, goal)))
}

pub(super) fn gate(v: &View<'_>, q: &QuestRecord) -> bool {
    ready_to_leave(v, q)
        && v.rpg.fast_travel_enabled
        && v.world
            .is_some_and(|w| !w.scene.is_interior && w.world_edid == "WastelandNV")
        && super::travel::arrived_at_fort(v)
}

#[derive(Default)]
pub(in super::super) struct Custody {
    held: Option<Vec<(u32, u32)>>,
    finished: bool,
}

impl Custody {
    // Record the locker stacks on both live play and replay. When the
    // original custody script stops, match them against the player's gain.
    pub(in super::super) fn observe(&mut self, v: &View<'_>, frame: u64) -> Result<(), String> {
        if self.finished || !matches!(v.rpg.get_global(v.esm, RESULT), 1. | 2.) {
            return Ok(());
        }
        let Some(w) = v.world else { return Ok(()) };
        let items = v.rpg.container_contents.get(&LOCKER);
        let stored = get_quest_var(v.esm, v.rpg, CUSTODY, "bFortEquipmentStored");
        let confiscated = get_quest_var(v.esm, v.rpg, FORT, "bEquipmentConfiscated");
        if self.held.is_none() && stored == Some(1.) && confiscated == Some(1.) {
            let mut stacks = std::collections::BTreeMap::new();
            for item in items.into_iter().flatten().filter(|it| it.count > 0) {
                let count = stacks
                    .entry(item.form_id)
                    .or_insert_with(|| v.rpg.item_count(item.form_id));
                *count = count.saturating_add(item.count);
            }
            println!("[route] Fort locker f={frame} stored={stacks:?}");
            self.held = Some(stacks.into_iter().collect());
        }
        let Some(expected) = &self.held else {
            return Ok(());
        };
        if stored == Some(0.) && confiscated == Some(0.) && v.rpg.stopped_quests.contains(&CUSTODY)
        {
            if items.is_some_and(|rows| rows.iter().any(|item| item.count > 0))
                || expected
                    .iter()
                    .any(|&(id, count)| v.rpg.item_count(id) < count)
            {
                return Err(format!("Fort locker did not restore {expected:?}"));
            }
            println!(
                "[route] Fort locker f={frame} restored={expected:?} at {}",
                w.current_cell
            );
            self.finished = true;
        }
        Ok(())
    }

    pub(super) fn waiting(&self, v: &View<'_>) -> bool {
        self.held.is_some()
            && !self.finished
            && v.world.is_some_and(|w| {
                !w.scene.is_interior
                    && w.world_edid != "TheFortWorld"
                    && w.world_edid != "WastelandNV"
            })
    }
}

#[test]
fn bunker_reports_cannot_substitute_another_routes_outcome() {
    for q in ["VMQHouse1", "VMQHouse2", "VMQYesMan01"] {
        assert!(report_matches(q, 1.));
        assert!(!report_matches(q, 0.));
        assert!(!report_matches(q, 2.));
    }
    assert!(report_matches("VMQ02", 2.));
    assert!(!report_matches("VMQ02", 1.));
    assert!(!report_matches("VMQ02", 0.));
    assert!(!report_matches("VMQ05", 1.));
    assert!(!report_matches("VMQ05", 2.));
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let briefing = esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == 0x144613)
        .unwrap();
    assert_eq!(
        briefing.speaker_id,
        Some(esm.persistent_actors[&CAESAR].base_id)
    );
    assert!(esm.quests[&LEGION]
        .objectives
        .iter()
        .any(|o| o.index == 7 && o.target_refs.contains(&CAESAR)));
    assert!(esm.quests[&LEGION]
        .objectives
        .iter()
        .any(|o| o.index == 10 && o.target_refs.contains(&BACK)));
    let independent = esm.find_quest_by_edid("VMQYesMan01").unwrap();
    assert!(independent.objectives.iter().any(|o| o.index == 36
        && o.target_refs.contains(&0x1164fa)
        && o.target_refs.contains(&0x16a21e)));
    assert!(esm.find_map_marker_by_id(STRIP_GATE).is_some());
    let keeper = &esm.scripts[&esm.quests[&CUSTODY].script_id.unwrap()];
    assert!(keeper.refs.contains(&LOCKER));
    assert!(keeper.find_var_index("bFortEquipmentStored").is_some());
}
