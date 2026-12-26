//! House and Yes Man share the El Dorado wall terminal. Its script also
//! fails an unfinished protection detail, so never select the command before
//! that quest has stopped. The game's own response must consume the chip.
use super::{active, dist, lucky38, row, target, travel, AppOverlay, Goal, InputFrame, Vec3, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

const GUARD: u32 = 0x131f08;
const CHIP: u32 = 0x1554ed;
const POWER: u32 = 0x126d9e;
const CELL: u32 = 0xe8202;
const ENTRY: u32 = 0xe7e11;
const EXIT: u32 = 0xe82ba;
const PANEL: u32 = 0x12910e;
const BASE: u32 = 0x12910b;
const MESSAGE: u32 = 0x129110;
pub(super) const TRADING_POST: u32 = travel::FREESIDE[0];

fn assignment(name: &str, live: impl Fn(i32) -> bool) -> Option<(i32, i32)> {
    match name {
        "VMQHouse7" if live(76) && !live(78) => Some((76, 78)),
        "VMQYesMan03" if !live(75) && !live(90) => {
            [80, 77].into_iter().find(|&i| live(i)).map(|i| (i, 90))
        }
        _ => None,
    }
}

pub(super) fn run_to_panel(v: &View<'_>, q: &QuestRecord) -> bool {
    matches!(q.edid.as_str(), "VMQHouse7" | "VMQYesMan03")
        && v.world.is_some_and(|w| w.scene.cell_form_id == Some(CELL))
}

pub(super) fn guard_running(v: &View<'_>) -> bool {
    let enabled = v.esm.quests.get(&GUARD).is_some_and(|q| q.flags & 1 != 0);
    !v.rpg.stopped_quests.contains(&GUARD)
        && !v.rpg.failed_quests.contains(&GUARD)
        && (enabled || v.rpg.quests.iter().any(|q| q.quest_id == GUARD))
}

fn request(v: &View<'_>, q: &QuestRecord) -> Option<(i32, i32)> {
    let (step, report) = assignment(&q.edid, |i| active(v, q.form_id, i))?;
    if guard_running(v)
        || v.rpg.failed_quests.contains(&q.form_id)
        || v.rpg.stopped_quests.contains(&q.form_id)
        || v.rpg.item_count(CHIP) == 0
        || v.rpg.get_global(v.esm, POWER) != 0.
        || v.rpg.destroyed_refs.contains(&PANEL)
        || !v.rpg.is_ref_enabled(v.esm, PANEL)
    {
        return None;
    }
    let objective = q.objectives.iter().find(|o| o.index == step)?;
    if !v
        .rpg
        .eligible_quest_targets(v.esm, objective, v.world?.scene.cell_form_id)
        .contains(&PANEL)
    {
        return None;
    }
    Some((step, report))
}

fn at_panel(v: &View<'_>) -> bool {
    v.world.is_some_and(|w| {
        w.scene.cell_form_id == Some(CELL)
            && !w.director.player_controls.activate_disabled
            && !w.director.player_controls.movement_disabled
            && w.scene
                .terminals
                .iter()
                .any(|t| t.form_id == PANEL && t.base_id == BASE)
    })
}

fn offered(v: &View<'_>, m: &crate::MessageBoxState) -> Option<usize> {
    let record = v.esm.messages.get(&MESSAGE)?;
    if !m.matches_record(record) || !at_panel(v) {
        return None;
    }
    lucky38::offered_floor(m, &record.buttons, 1)
}

pub(super) fn prompt(
    v: &View<'_>,
    q: &QuestRecord,
    goal: Option<(u32, i32, u32)>,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    if m.record_id != Some(MESSAGE) {
        return Ok(None);
    }
    let (step, _) =
        request(v, q).ok_or("Substation prompt without a safe live assignment and chip")?;
    if goal != Some((q.form_id, step, PANEL)) {
        return Err("Substation message outside its terminal activation".into());
    }
    let index = offered(v, m).ok_or("Live substation menu does not offer chip installation")?;
    Ok(Some(row(m.selected, index, CONTROLLER_BUTTON_A)))
}

// Follow the service road south from the previously visited 188, past Vault
// 11 and along the northern approach to the substation's outer door.
const ROAD: &[(f32, f32)] = &[
    (0., 0.),
    (661., -3362.),
    (2837., -6818.),
    (-491., -11298.),
    (-2667., -13090.),
    (-2923., -15138.),
    (-4971., -17186.),
    (-6123., -17186.),
    (-6763., -17186.),
    (-7403., -17058.),
    (-8043., -16802.),
    (-8299., -15266.),
    (-8811., -14882.),
    (-9067., -13986.),
    (-9835., -13986.),
    (-11499., -13858.),
    (-11883., -14370.),
    (-12651., -14626.),
    (-13419., -14114.),
    (-15211., -13730.),
    (-15851., -13090.),
];

#[derive(Default)]
pub(super) struct Visit {
    leg: usize,
    offered: Option<(i32, i32, u32)>,
    pressed: Option<(i32, i32, u32, u64)>,
    verified: bool,
}

impl Visit {
    pub(super) fn bend(&self, id: u32) -> bool {
        id == TRADING_POST && (1..ROAD.len()).contains(&self.leg)
    }

    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        objective: i32,
    ) -> Result<Option<(u32, Goal)>, String> {
        let Some(w) = v.world else { return Ok(None) };
        let approach = |id| target(v, id, false, false).map(|(goal, _)| (id, goal));
        if !matches!(q.edid.as_str(), "VMQHouse7" | "VMQYesMan03") {
            return Ok(None);
        }
        if w.scene.cell_form_id == Some(CELL) && self.verified {
            return Ok(approach(EXIT));
        }
        let Some((step, _)) = assignment(&q.edid, |i| active(v, q.form_id, i)) else {
            return Ok(None);
        };
        if objective != step {
            return Ok(None);
        }
        if request(v, q).is_none() {
            return Err(format!("{} {step} lacks eligible substation target, chip or clearance. Protection running={} chips={}",q.edid, guard_running(v), v.rpg.item_count(CHIP)));
        }
        if q.edid == "VMQYesMan03" {
            if let Some(lift) = lucky38::elevator(v, lucky38::Floor::Casino)? {
                return Ok(Some(lift));
            }
        }
        if w.scene.cell_form_id == Some(CELL) {
            if !at_panel(v) {
                return Err("Missing original El Dorado wall terminal".into());
            }
            return Ok(approach(PANEL));
        }
        if !w.scene.is_interior && w.world_edid == "WastelandNV" {
            let marker = v
                .esm
                .find_map_marker_by_id(TRADING_POST)
                .ok_or("Missing 188 marker")?;
            while let Some(&(x, y)) = ROAD.get(self.leg) {
                let point = Vec3::new(marker.pos[0] + x, marker.pos[1] + y, w.player.foot_pos.z);
                if dist(w.player.foot_pos, point) > if self.leg == 0 { 480. } else { 110. } {
                    return Ok(Some((TRADING_POST, Goal::Reach(point))));
                }
                println!("[substation] leg={} foot={:?}", self.leg, w.player.foot_pos);
                self.leg += 1;
            }
            return Ok(approach(ENTRY));
        }
        Ok(None)
    }
}

impl super::Pilot {
    // Recompute the original visible button and handoff on replay, without
    // consulting the most recent navigation goal or any generated input.
    pub(in super::super) fn observe_substation(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        frame: u64,
        previous: InputFrame,
    ) -> Result<(), String> {
        if !matches!(q.edid.as_str(), "VMQHouse7" | "VMQYesMan03") {
            return Ok(());
        }
        let state = &mut self.substation;
        if state.verified {
            return Ok(());
        }
        if let Some((index, report, before)) = state.offered.take() {
            if previous.held(CONTROLLER_BUTTON_A)
                && !matches!(v.overlay, AppOverlay::MessageBox(m) if m.record_id == Some(MESSAGE))
            {
                state.pressed = Some((index, report, before, frame));
                println!("[substation] f={frame} {} QOBJ={index} message={MESSAGE:08X} ITXT=1 chips={before}",q.edid);
            }
        }
        if let AppOverlay::MessageBox(m) = v.overlay {
            if m.record_id == Some(MESSAGE) && offered(v, m) == Some(m.selected) {
                let (index, report) = request(v, q)
                    .ok_or("Substation confirmation during an ineligible assignment")?;
                state.offered = Some((index, report, v.rpg.item_count(CHIP)));
            }
        }
        if let Some((index, report, before, start)) = state.pressed {
            let chips = v.rpg.item_count(CHIP);
            if chips.checked_add(1) == Some(before)
                && v.rpg.get_global(v.esm, POWER) == 1.
                && v.rpg.destroyed_refs.contains(&PANEL)
                && v.rpg.completed_objectives.contains(&(q.form_id, index))
                && active(v, q.form_id, report)
            {
                println!(
                    "[substation] f={frame} {} report={report} chips={chips} power=1",
                    q.edid
                );
                state.verified = true;
                state.pressed = None;
            } else if frame > start + 90 || !at_panel(v) {
                return Err("No script receipt for the El Dorado chip".into());
            }
        }
        let report = if q.edid == "VMQHouse7" { 78 } else { 90 };
        if active(v, q.form_id, report) && !state.verified {
            return Err(format!(
                "{} report {report} without an earlier confirmed chip installation",
                q.edid
            ));
        }
        Ok(())
    }
}

#[test]
fn an_optional_live_protection_detail_precedes_the_override() {
    let step = |q, offered: &[i32]| assignment(q, |i| offered.contains(&i));
    assert_eq!(step("VMQHouse7", &[76]), Some((76, 78)));
    assert_eq!(step("VMQHouse7", &[78]), None);
    assert_eq!(step("VMQHouse6", &[76]), None);
    assert_eq!(step("VMQYesMan03", &[75, 80]), None);
    assert_eq!(step("VMQYesMan03", &[77]), Some((77, 90)));
    assert_eq!(step("VMQYesMan03", &[80]), Some((80, 90)));
    assert_eq!(step("VMQYesMan03", &[80, 90]), None);
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    use openbryo_world::script::{
        scda_calls_function, FN_REMOVE_ITEM, FN_SET_DESTROYED, FN_SHOW_MESSAGE,
    };
    assert!(esm.find_map_marker_by_id(TRADING_POST).is_some());
    assert_eq!(
        esm.find_interior_cell("EDSubstation").unwrap().form_id,
        CELL
    );
    assert_eq!(esm.find_quest_by_edid("VMQ03a").unwrap().form_id, GUARD);
    let owner = esm.resolve_object_script(BASE).unwrap();
    let script = &esm.scripts[&owner];
    for id in [GUARD, MESSAGE, CHIP, POWER] {
        assert!(script.refs.contains(&id));
    }
    for op in [FN_SHOW_MESSAGE, FN_REMOVE_ITEM, FN_SET_DESTROYED] {
        assert!(scda_calls_function(&script.bytecode, op));
    }
    let menu = &esm.messages[&MESSAGE];
    assert_eq!(menu.buttons.len(), 2);
    assert!(menu.button_conditions[1].iter().any(|c| c.func_id
        == openbryo_formats::esm::CTDA_GET_ITEM_COUNT
        && c.param1 == CHIP
        && c.comp_val == 1.
        && c.operator == 0x60));
    for (name, index) in [("VMQHouse7", 76), ("VMQYesMan03", 80), ("VMQYesMan03", 77)] {
        let mission = esm.find_quest_by_edid(name).unwrap();
        assert!(script.refs.contains(&mission.form_id));
        assert!(mission
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&PANEL)));
    }
}
