//! State changes for live input and replay. Only the original guards and
//! quest are allowed to take equipment and release the courier again.
use super::*;

#[derive(Default)]
pub(in super::super) struct Visit {
    last: Option<Sample>,
    custody: Vec<(u32, u32)>,
}

#[derive(PartialEq)]
struct Sample {
    cell: Option<u32>,
    task: i32,
    admitted: bool,
    controls: bool,
    speech: Option<u32>,
    travel: bool,
    armed: bool,
    collar: u32,
    ranger: i32,
    stored: usize,
    terminal: Option<u32>,
    objective: Option<i32>,
    stage: u16,
}

impl super::super::Pilot {
    pub(in super::super::super) fn observe_valley(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        frame: u64,
    ) -> Result<(), String> {
        let Some(w) = v.world else { return Ok(()) };
        if !matches!(
            q.edid.as_str(),
            "VMQHouse5" | "VMQ02" | "VMQ05" | "VMQYesMan02"
        ) {
            return Ok(());
        }
        let Some(task) = q
            .objectives
            .iter()
            .find(|o| mission(v, q, o.index).is_some())
        else {
            return Ok(());
        };
        if !matches!(w.scene.cell_form_id, Some(FOYER | HALL | COMMAND | CAMP))
            && !w.scene.triggers.iter().any(|t| t.form_id == BLAST)
        {
            return Ok(());
        }
        let sample = Sample {
            cell: w.scene.cell_form_id,
            task: task.index,
            admitted: get_quest_var(v.esm, v.rpg, DIALOGUE, "HowPlayerEntered") == Some(5.),
            controls: !w.director.player_controls.movement_disabled,
            speech: match v.overlay {
                AppOverlay::Dialogue(s) => s.current_info_id,
                _ => None,
            },
            travel: v.rpg.fast_travel_enabled,
            armed: armed(v),
            collar: v.rpg.item_count(0xe3791),
            ranger: get_quest_var(v.esm, v.rpg, DIALOGUE, "RangerState")
                .ok_or("Missing ranger state")? as i32,
            stored: v
                .rpg
                .container_contents
                .get(&STASH)
                .map_or(0, |items| items.iter().filter(|i| i.count > 0).count()),
            terminal: match v.overlay {
                AppOverlay::Terminal(t) => Some(t.menu_id),
                _ => None,
            },
            objective: [9, 5, 1, 15].into_iter().find(|&i| active(v, SIDE, i)),
            stage: v.rpg.quest_stage(SIDE),
        };
        let seen = &mut self.valley_visit;
        if seen.last.as_ref() == Some(&sample) {
            return Ok(());
        }
        if sample.stored > 0 && seen.custody.is_empty() {
            let mut expected = std::collections::BTreeMap::new();
            for i in &v.rpg.container_contents[&STASH] {
                let n = expected
                    .entry(i.form_id)
                    .or_insert_with(|| v.rpg.item_count(i.form_id));
                *n = n.saturating_add(i.count);
            }
            seen.custody = expected.into_iter().collect();
        } else if !seen.custody.is_empty() && sample.stored == 0 {
            for &(id, count) in &seen.custody {
                if v.rpg.item_count(id) < count {
                    return Err(format!(
                        "Hidden Valley locker lost {id:08X}, expected {count}"
                    ));
                }
            }
            println!("[valley] returned {} stacks f={frame}", seen.custody.len());
            seen.custody.clear();
        }
        if !seen.custody.is_empty() && !w.scene.is_interior {
            return Err("Hidden Valley equipment still held at departure".into());
        }
        println!("[valley] f={frame} cell={} {}={} VMS55={} objective={:?} escort={} controls={} travel={} locker={} dialogue={:X?} terminal={:X?} armed={} science={} speech={} collar={} ranger={} hour={:.2}", w.current_cell,q.edid,sample.task,sample.stage,sample.objective,sample.admitted,sample.controls,sample.travel,sample.stored,sample.speech,sample.terminal,sample.armed,v.rpg.skill(crate::Skill::Science),v.rpg.skill(crate::Skill::Speech),sample.collar,sample.ranger,v.rpg.game_hour);
        seen.last = Some(sample);
        Ok(())
    }
}
