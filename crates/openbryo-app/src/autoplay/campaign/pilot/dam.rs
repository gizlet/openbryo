//! The control room's talking activator is bound to a different speaker in
//! each battle. The installed upgrade decides which commands that speaker
//! actually offers. All movements use the live portal graph and reticle.
use super::{active, lucky38, row, target, AppOverlay, Goal, InputFrame, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;
use openbryo_world::script::get_quest_var;

const HOUSE: u32 = 0x154234;
const INDEPENDENT: u32 = 0x154233;
const CONTROLLER: u32 = 0x133075;
const LEGION_BATTLE: u32 = 0x137ab9;
const FORT: u32 = 0x132f3c;
const MR_HOUSE: u32 = 0x1264c5;
const YES_MAN: u32 = 0x1164fa;
const PANEL: u32 = 0x153fce;
const EAST: u32 = 0x153fb3;
const WEST: u32 = 0x153fc7;
const PLANT: u32 = 0x175d68;
const ENTRY: u32 = 0x15423c;
const SECOND_TOWER: u32 = 0x1699f6;
const THIRD_TOWER: u32 = 0x1699f5;
const VAULT: u32 = 0x154238;
const LEGATE_CAMP_EXT_GATE: u32 = 0x0014_65e7;
const LEGATE_CAMP_GATE: u32 = 0x0014_4ee3;
const CHECKPOINT_CELL: u32 = 0x0013_3880;
const CHECKPOINT_EXT_WEST: u32 = 0x0013_3931;
const CHECKPOINT_INT_WEST: u32 = 0x0013_3951;
const CHECKPOINT_EXT_EAST: u32 = 0x0013_c8c9;
const CHECKPOINT_INT_EAST: u32 = 0x0013_daaa;
const ODECK_CELL: u32 = 0x0013_0dde;
const ODECK_EXT_DOOR: u32 = 0x0013_155f;
const ODECK_ELEV_DOOR: u32 = 0x0013_151c;
const POWER_PLANT_01: u32 = 0x0012_06d8;
const POWER_PLANT_04: u32 = 0x0014_4125;
const POWER_PLANT_03: u32 = 0x0013_ec23;
const POWER_PLANT_02: u32 = 0x0014_4126;
const OLIVER_AREA: u32 = 0x0013_3172;
const OLIVER_REF: u32 = 0x0013_4db4;
const OLIVER_INT_DOOR: u32 = 0x0013_334a;
const LEGATE_CAMP_TENT: u32 = 0x0014_7554;
const LEGATE_TENT_TRIGGER: u32 = 0x0014_da63;
const LEGATE_LANIUS: u32 = 0x0013_7a9d;
const GENERAL_OLIVER_BASE: u32 = 0x0013_00a9;
const GENERAL_OLIVER_CAMP: u32 = 0x0014_83f1;
const LEGATE_END_TRIGGER: u32 = 0x0014_83fc;
const HOUSE_SECURITRON: u32 = 0x0015_a0bc;
const YES_MAN_CAMP: u32 = 0x0015_54ea;
// Authored persistent ESM markers along the curved Hoover Dam highway west and
// east of the central HooverDamIntCheckPoint interior cell.
const DAM_WEST_ROAD: &[u32] = &[
    0x0013_a9b3, // vHDZone01TrooperMarker (66745, 23882, 4357)
    0x0013_1567, // VHDTowerDoorExt01REF   (68279, 26270, 4344)
    0x0013_1566, // VHDTowerDoorExt02REF   (71992, 28996, 4344)
];
const DAM_EAST_ROAD: &[u32] = &[
    0x0013_1565, // VHDTowerDoorExt03REF                (77623, 28992, 4344)
    0x0013_7aa4, // VHDLegionPackageDestination02Marker (81166, 27048, 4365)
    0x0015_ce02, // vHDNCRZone09Trigger                 (84180, 23104, 4395)
];
// Authored persistent ESM markers along the canyon road from Legate's Camp
// entrance gate through the main gate and central plaza up to Lanius's ridge.
pub(super) const LEGATE_CAMP_ROAD: &[u32] = &[
    0x0015_a0bc, // VHDSecuritronHouseREF                    (102569, 18669, 5344)
    0x0014_83f2, // vHDLegateCampOliverMarker                (103968, 18720, 5358)
    0x0014_80b9, // VHDLegionLegateCampPreBattleEnableMarker (106144, 19152, 5248)
    0x0016_9561, // VLegateWaitPlayerMarker                  (108663, 20071, 5955)
];

pub(super) fn legate_camp_east_waypoint(v: &View<'_>, foot: super::Vec3) -> Option<(u32, Goal)> {
    for &rid in LEGATE_CAMP_ROAD {
        if let Some(&raw) = v.esm.persistent_positions.get(&rid) {
            let pos = super::Vec3::from_array(raw);
            if foot.x < pos.x - 160.0 && super::dist(foot, pos) > 320.0 {
                return Some((rid, Goal::Reach(pos)));
            }
        }
    }
    None
}

// (objective, physical reference, base, MESG). All use original ITXT 1.
const COMMANDS: [(i32, u32, u32, u32); 3] = [
    (10, PANEL, 0x15423a, 0x1554e2),
    (20, EAST, 0x153fb2, 0x153fb5),
    (25, WEST, 0x153fc6, 0x153fc8),
];

fn speaker(quest: u32) -> Option<(u32, u8)> {
    match quest {
        HOUSE => Some((MR_HOUSE, 3)),
        INDEPENDENT => Some((YES_MAN, 4)),
        _ => None,
    }
}

pub(super) fn east_dam(v: &View<'_>, q: &QuestRecord) -> bool {
    match q.edid.as_str() {
        "VHDHouseBattle" | "VHDIndependentBattle" => active(v, q.form_id, 40),
        "VHDLegionBattle" => {
            active(v, q.form_id, 10)
                && v.world
                    .is_some_and(|w| !w.scene.is_interior && w.world_edid == "WastelandNV")
        }
        "vHDBattleController" => {
            (active(v, q.form_id, 10) || active(v, q.form_id, 45))
                && v.world
                    .is_some_and(|w| !w.scene.is_interior && w.world_edid == "WastelandNV")
        }
        _ => false,
    }
}

pub(super) fn crossing(v: &View<'_>, q: &QuestRecord) -> bool {
    let Some(w) = v.world else { return false };
    match q.edid.as_str() {
        "VHDHouseBattle" | "VHDIndependentBattle" => {
            active(v, q.form_id, 10)
                || active(v, q.form_id, 20)
                || active(v, q.form_id, 25)
                || active(v, q.form_id, 30)
                || active(v, q.form_id, 40)
        }
        "VHDLegionBattle" => {
            (active(v, q.form_id, 10) || active(v, q.form_id, 20)) && !active(v, q.form_id, 30)
        }
        "vHDBattleController" => {
            (active(v, q.form_id, 10) || active(v, q.form_id, 45))
                && (w.scene.is_interior || w.world_edid == "WastelandNV")
        }
        _ => false,
    }
}

fn controls(quest: u32, used: u32, state: u8, upgrade: bool, step: i32, installed: bool) -> bool {
    if speaker(quest) != Some((used, state)) {
        return false;
    }
    match step {
        10 => !installed,
        20 => installed && (quest == HOUSE || upgrade),
        25 => installed && quest == INDEPENDENT && !upgrade,
        _ => false,
    }
}

fn var(v: &View<'_>, key: &str) -> bool {
    get_quest_var(v.esm, v.rpg, INDEPENDENT, key).is_some_and(|x| x > 0.)
}

fn requested(v: &View<'_>, q: &QuestRecord, step: i32) -> bool {
    let Some(actor) = v.rpg.talking_activator_actor(PANEL) else {
        return false;
    };
    let state = get_quest_var(v.esm, v.rpg, CONTROLLER, "iBattleState").unwrap_or(0.);
    controls(
        q.form_id,
        actor,
        state as u8,
        v.rpg.get_global(v.esm, FORT) == 1.,
        step,
        var(v, "bOverrideChipInstalled"),
    ) && active(v, q.form_id, step)
        && i32::from(v.rpg.quest_stage(q.form_id)) == step
        && !v.rpg.failed_quests.contains(&q.form_id)
        && !v.rpg.stopped_quests.contains(&q.form_id)
        && v.rpg
            .quests
            .iter()
            .any(|p| p.quest_id == q.form_id && !p.completed)
}

fn offer(
    v: &View<'_>,
    q: &QuestRecord,
    m: &crate::MessageBoxState,
) -> Result<Option<(i32, u32, u32, usize)>, String> {
    let Some(&(step, id, base, message)) = COMMANDS.iter().find(|t| m.record_id == Some(t.3))
    else {
        return Ok(None);
    };
    let w = v.world.ok_or("No world for power controls")?;
    let record = v
        .esm
        .messages
        .get(&message)
        .ok_or("Missing power command")?;
    let live = q
        .objectives
        .iter()
        .find(|o| o.index == step)
        .is_some_and(|o| {
            v.rpg
                .eligible_quest_targets(v.esm, o, w.scene.cell_form_id)
                .contains(&id)
        });
    if !live
        || !requested(v, q, step)
        || !m.matches_record(record)
        || !v.rpg.is_ref_enabled(v.esm, id)
        || v.rpg.destroyed_refs.contains(&id)
        || !w
            .scene
            .activators
            .iter()
            .any(|a| a.form_id == id && a.base_id == base && !a.name.trim().is_empty())
    {
        return Err(format!(
            "Unexpected dam command {message:08X} on {id:08X} in {}",
            q.edid
        ));
    }
    let choice =
        lucky38::offered_floor(m, &record.buttons, 1).ok_or("Dam command was not offered")?;
    Ok(Some((step, id, message, choice)))
}

pub(super) fn prompt(
    v: &View<'_>,
    q: &QuestRecord,
    goal: Option<(u32, i32, u32)>,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    let Some((step, id, _, choice)) = offer(v, q, m)? else {
        return Ok(None);
    };
    if goal != Some((q.form_id, step, id)) {
        return Err("Dam command has a different owner".into());
    }
    Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)))
}

pub(super) fn goal(
    v: &View<'_>,
    q: &QuestRecord,
    step: i32,
) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let approach = |id| target(v, id, false, false).map(|(g, _)| (id, g));
    let cell = w.scene.cell_form_id;
    // After Lanius's greeting completes VMQ02 (stage 100), VHDLegionBattle is
    // still at stage 0 until the 1.5s OnTrigger fade inside LegateCampTent runs
    // `SetStage VHDLegionBattle 10` and teleports the player outside.
    if q.form_id == LEGION_BATTLE && cell == Some(LEGATE_CAMP_TENT) {
        if v.rpg.said_infos.contains(&0x0014_658e) {
            if let Some(trig) = w.scene.triggers.iter().find(|t| t.form_id == LEGATE_TENT_TRIGGER)
            {
                if super::dist(w.player.foot_pos, trig.pos) > 120.0 {
                    return Ok(Some((LEGATE_TENT_TRIGGER, Goal::Reach(trig.pos))));
                }
            }
            return Ok(Some((LEGATE_LANIUS, Goal::Reach(w.player.foot_pos))));
        }
        return Ok(approach(LEGATE_LANIUS));
    }
    if !active(v, q.form_id, step) {
        return Ok(None);
    }
    let marker_pos = |rid: u32| -> Option<super::Vec3> {
        v.esm
            .persistent_positions
            .get(&rid)
            .copied()
            .map(super::Vec3::from_array)
    };
    let dam_road_east = |foot: super::Vec3, road: &[u32]| -> Option<(u32, Goal)> {
        if road.first() == Some(&DAM_WEST_ROAD[0]) && foot.x < 67_800.0 && foot.y < 23_600.0 {
            let rid = DAM_WEST_ROAD[0];
            if let Some(pos) = marker_pos(rid) {
                return Some((rid, Goal::Reach(pos)));
            }
        }
        for &rid in road {
            if let Some(pos) = marker_pos(rid) {
                if foot.x < pos.x - 180.0 && super::dist(foot, pos) > 360.0 {
                    return Some((rid, Goal::Reach(pos)));
                }
            }
        }
        None
    };
    let dam_road_west = |foot: super::Vec3, road: &[u32]| -> Option<(u32, Goal)> {
        for &rid in road.iter().rev() {
            if let Some(pos) = marker_pos(rid) {
                if foot.x > pos.x + 180.0 && super::dist(foot, pos) > 360.0 {
                    return Some((rid, Goal::Reach(pos)));
                }
            }
        }
        None
    };
    let legate_camp_east = |foot: super::Vec3| -> Option<(u32, Goal)> {
        for &rid in LEGATE_CAMP_ROAD {
            if let Some(pos) = marker_pos(rid) {
                if foot.x < pos.x - 160.0 && super::dist(foot, pos) > 320.0 {
                    return Some((rid, Goal::Reach(pos)));
                }
            }
        }
        None
    };
    // Omit the ridge top marker (index 3) when descending from Lanius's ridge:
    // the switchback heads briefly east before looping down to the plaza.
    let legate_camp_west = |foot: super::Vec3, min_x: f32| -> Option<(u32, Goal)> {
        for &rid in LEGATE_CAMP_ROAD[..3].iter().rev() {
            if let Some(pos) = marker_pos(rid) {
                if pos.x >= min_x && foot.x > pos.x + 160.0 && super::dist(foot, pos) > 320.0 {
                    return Some((rid, Goal::Reach(pos)));
                }
            }
        }
        None
    };
    // Legion Hoover Dam battle: exit Legate's Camp -> east dam -> Checkpoint ->
    // west dam -> Visitor Center -> level-floor PowerPlant01..04 -> Oliver.
    if q.form_id == LEGION_BATTLE {
        if step == 10 {
            if cell == Some(CHECKPOINT_CELL) {
                return Ok(approach(CHECKPOINT_INT_WEST));
            }
            if !w.scene.is_interior && w.world_edid == "WastelandNV" {
                if w.player.foot_pos.x >= 94_000.0 {
                    if let Some(wp) = legate_camp_west(w.player.foot_pos, 0.0) {
                        return Ok(Some(wp));
                    }
                    return Ok(approach(LEGATE_CAMP_GATE));
                }
                if w.player.foot_pos.x >= 74_800.0 {
                    if let Some(wp) = dam_road_west(w.player.foot_pos, DAM_EAST_ROAD) {
                        return Ok(Some(wp));
                    }
                    return Ok(approach(CHECKPOINT_EXT_EAST));
                }
                if let Some(wp) = dam_road_west(w.player.foot_pos, DAM_WEST_ROAD) {
                    return Ok(Some(wp));
                }
                return Ok(approach(ODECK_EXT_DOOR));
            }
            if cell == Some(ODECK_CELL) {
                return Ok(approach(ODECK_ELEV_DOOR));
            }
            if cell == Some(POWER_PLANT_01) {
                return Ok(approach(0x0014_4127));
            }
        }
        if step == 20 {
            if cell == Some(POWER_PLANT_01) {
                return Ok(approach(0x0014_4127));
            }
            if cell == Some(POWER_PLANT_02) {
                return Ok(approach(0x0014_4181));
            }
            if cell == Some(POWER_PLANT_03) {
                return Ok(approach(0x0014_42fa));
            }
            if cell == Some(POWER_PLANT_04) {
                return Ok(approach(0x0013_3173));
            }
            if cell == Some(OLIVER_AREA) {
                if get_quest_var(v.esm, v.rpg, LEGION_BATTLE, "OliverFightDone").unwrap_or(0.0)
                    >= 2.0
                {
                    return Ok(Some((OLIVER_REF, Goal::Reach(w.player.foot_pos))));
                }
                return Ok(approach(OLIVER_REF));
            }
        }
        if step == 40 || step == 41 {
            if cell == Some(OLIVER_AREA) {
                return Ok(approach(OLIVER_INT_DOOR));
            }
            if cell == Some(POWER_PLANT_04) {
                return Ok(approach(LEGATE_LANIUS));
            }
        }
        return Ok(None);
    }
    // NCR Hoover Dam battle: follow the level-floor turbine corridor out of
    // Power Plant 04 -> 03 -> 02 -> 01, west dam -> Checkpoint -> east dam ->
    // same-worldspace Legate's Camp XTEL gate -> camp road.
    if q.form_id == CONTROLLER {
        if step == 45 {
            if !w.scene.is_interior && w.world_edid == "WastelandNV" {
                if !v.rpg.is_ref_enabled(v.esm, GENERAL_OLIVER_CAMP) {
                    if let Some(wp) = legate_camp_west(w.player.foot_pos, 105_000.0) {
                        return Ok(Some(wp));
                    }
                    return Ok(approach(LEGATE_END_TRIGGER));
                }
                if let Some(wp) = legate_camp_west(w.player.foot_pos, 103_800.0) {
                    return Ok(Some(wp));
                }
            }
            return Ok(None);
        }
        if step == 10 {
            if cell == Some(POWER_PLANT_04) {
                return Ok(approach(0x0013_f074));
            }
            if cell == Some(POWER_PLANT_03) {
                return Ok(approach(0x0014_42fb));
            }
            if cell == Some(POWER_PLANT_02) {
                return Ok(approach(0x0014_4180));
            }
            if cell == Some(CHECKPOINT_CELL) {
                return Ok(approach(CHECKPOINT_INT_EAST));
            }
            if !w.scene.is_interior && w.world_edid == "WastelandNV" {
                if w.player.foot_pos.x < 74_800.0 {
                    if let Some(wp) = dam_road_east(w.player.foot_pos, DAM_WEST_ROAD) {
                        return Ok(Some(wp));
                    }
                    return Ok(approach(CHECKPOINT_EXT_WEST));
                }
                if w.player.foot_pos.x < 94_000.0 {
                    if let Some(wp) = dam_road_east(w.player.foot_pos, DAM_EAST_ROAD) {
                        return Ok(Some(wp));
                    }
                    return Ok(approach(LEGATE_CAMP_EXT_GATE));
                }
                if let Some(wp) = legate_camp_east(w.player.foot_pos) {
                    return Ok(Some(wp));
                }
            }
        }
        return Ok(None);
    }
    if speaker(q.form_id).is_none() {
        return Ok(None);
    }
    if step == 50 && !w.scene.is_interior && w.world_edid == "WastelandNV" {
        if !v.rpg.is_ref_enabled(v.esm, GENERAL_OLIVER_CAMP) {
            if let Some(wp) = legate_camp_west(w.player.foot_pos, 105_000.0) {
                return Ok(Some(wp));
            }
            return Ok(approach(LEGATE_END_TRIGGER));
        }
        if let Some(wp) = legate_camp_west(w.player.foot_pos, 103_800.0) {
            return Ok(Some(wp));
        }
    }
    if step == 90 {
        let finisher = if q.form_id == HOUSE {
            HOUSE_SECURITRON
        } else {
            YES_MAN_CAMP
        };
        if let Some(wp) = approach(finisher) {
            return Ok(Some(wp));
        }
    }
    if step == 40 && !w.scene.is_interior && w.world_edid == "WastelandNV" {
        if w.player.foot_pos.x < 94_000.0 {
            if let Some(wp) = dam_road_east(w.player.foot_pos, DAM_EAST_ROAD) {
                return Ok(Some(wp));
            }
            return Ok(approach(LEGATE_CAMP_EXT_GATE));
        }
        if let Some(wp) = legate_camp_east(w.player.foot_pos) {
            return Ok(Some(wp));
        }
    }
    if step == 30 {
        if cell == Some(PLANT) && v.rpg.unlocked_refs.contains(&0x133899) {
            return Ok(approach(0x133899));
        }
        if cell == Some(THIRD_TOWER) {
            return Ok(approach(0x130dea));
        }
        if !w.scene.is_interior && w.world_edid == "WastelandNV" {
            let point = w
                .scene
                .triggers
                .iter()
                .find(|t| t.form_id == VAULT)
                .map(|t| t.pos)
                .or_else(|| {
                    v.esm
                        .persistent_positions
                        .get(&VAULT)
                        .copied()
                        .map(super::Vec3::from_array)
                })
                .ok_or("Missing eastern battle trigger")?;
            return Ok(Some((VAULT, Goal::Reach(point))));
        }
    }
    if !matches!(step, 10 | 20 | 25) {
        return Ok(None);
    }
    if step == 10 && var(v, "bOverrideChipInstalled") {
        // The face comes alive before the proxy greeting advances the quest.
        return Ok(Some((PANEL, Goal::Reach(w.player.foot_pos))));
    }
    if !requested(v, q, step) {
        return Err(format!(
            "{} QOBJ={step} does not match the live control-room binding",
            q.edid
        ));
    }
    if step == 10 && cell == Some(SECOND_TOWER) {
        return Ok(approach(0x13388f));
    }
    if step == 10 && cell == Some(PLANT) {
        if v.rpg.destroyed_refs.contains(&PANEL) {
            // The activation gate opens only after the player walks into
            // the original trigger while one of these battles is running.
            let gate = w
                .scene
                .triggers
                .iter()
                .find(|t| t.form_id == ENTRY)
                .ok_or("Missing control-room entry trigger")?;
            return Ok(Some((ENTRY, Goal::Reach(gate.pos))));
        }
        return Ok(approach(PANEL));
    }
    if step == 20 && cell == Some(PLANT) && !v.rpg.unlocked_refs.contains(&0x153fb9) {
        return Err("The east power door did not unlock after the briefing".into());
    }
    Ok(None)
}

pub(super) fn priority(
    v: &View<'_>,
    q: &QuestRecord,
    session: &crate::DialogueSession,
    info: u32,
) -> Option<u8> {
    if matches!(q.form_id, HOUSE | INDEPENDENT | CONTROLLER | LEGION_BATTLE)
        && (session.speaker_ref_id == LEGATE_LANIUS
            || session.speaker_base_id == GENERAL_OLIVER_BASE)
        && v.rpg.skill(crate::Skill::Speech) >= 100
    {
        let starts_fight = v
            .esm
            .dialogue()
            .infos
            .iter()
            .find(|i| i.form_id == info)
            .is_some_and(|rec| {
                rec.result_scripts
                    .iter()
                    .chain(&rec.end_scripts)
                    .any(|s| {
                        openbryo_world::script::scda_calls_function(
                            &s.bytecode,
                            openbryo_world::script::FN_START_COMBAT,
                        )
                    })
            });
        if starts_fight {
            return None;
        }
        // Peaceful Speech 100 resolutions for Lanius and General Oliver.
        if session.speaker_ref_id == LEGATE_LANIUS
            && matches!(
                info,
                0x0015_9430
                    | 0x0015_9417
                    | 0x0015_9415
                    | 0x0015_943d
                    | 0x0015_943e
                    | 0x0015_943f
                    | 0x0015_9693
            )
        {
            return Some(29);
        }
        if session.speaker_base_id == GENERAL_OLIVER_BASE
            && matches!(
                info,
                0x0015_96b8
                    | 0x0015_96ba
                    | 0x0015_96bb
                    | 0x0015_993d
                    | 0x0015_9951
                    | 0x0015_96be
                    | 0x0015_96bf
                    | 0x0015_96c0
                    | 0x0015_9946
                    | 0x0015_9867
                    | 0x0015_9937
                    | 0x0015_9988
                    | 0x0015_9987
                    | 0x0015_998c
                    | 0x0015_998d
                    | 0x0014_c606
                    | 0x0014_c604
            )
        {
            return Some(29);
        }
    }
    if q.form_id == LEGION_BATTLE {
        if session.speaker_base_id == GENERAL_OLIVER_BASE
            && v.rpg.skill(crate::Skill::Speech) >= 100
        {
            // Avoid INFOs that activate VHDLegionOliverBattleTriggerREF when talking Oliver down.
            if matches!(info, 0x0014_c600 | 0x0014_c609 | 0x0014_c60c | 0x0014_c610) {
                return None;
            }
            return Some(match info {
                0x0014_0c7a | 0x0014_c60b => 26,
                0x0014_c5fd | 0x0014_c5ff => 27,
                0x0014_c602 | 0x0014_c603 => 28,
                0x0014_c606 | 0x0014_c604 => 29,
                _ => 0,
            });
        }
        return match (session.speaker_ref_id, info) {
            (LEGATE_LANIUS, 0x0014_4ed3 | 0x0014_4ed5) => Some(26),
            (LEGATE_LANIUS, 0x0014_658d) => Some(28),
            (LEGATE_LANIUS, 0x0014_658e) => Some(29),
            (LEGATE_LANIUS, 0x0014_c60f) => Some(28),
            _ => Some(0),
        };
    }
    if speaker(q.form_id).is_none() {
        return Some(0);
    }
    match (session.speaker_ref_id, info) {
        (HOUSE_SECURITRON, 0x0015_9b3d) | (YES_MAN_CAMP, 0x0017_9745) => Some(28),
        (0x15798c | 0x15798d, 0x157975)
            if active(v, q.form_id, 10) && v.rpg.skill(crate::Skill::Speech) >= 75 =>
        {
            Some(26)
        }
        (YES_MAN, 0x179155)
            if q.form_id == INDEPENDENT
                && v.rpg.get_global(v.esm, FORT) == 1.
                && session.talking_activator_ref == Some(PANEL)
                && session.current_info_id == Some(0x1554d6)
                && v.rpg.talking_activator_actor(PANEL) == Some(YES_MAN)
                && var(v, "bOverrideChipInstalled") =>
        {
            Some(28)
        }
        // An upgraded run must not fall through to the other decision
        // merely because it also has a stage-producing result script.
        (YES_MAN, 0x179155 | 0x179154) => None,
        _ => Some(0),
    }
}

#[derive(Default)]
pub(super) struct Receipt {
    selected: Option<(i32, u32, u32)>,
    pending: Option<(i32, u32, u64)>,
    installed: bool,
    powered: bool,
    greeting: Option<u32>,
    east_reply: bool,
    line: Option<u32>,
}

impl super::Pilot {
    pub(in super::super) fn observe_power(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        frame: u64,
        previous: InputFrame,
    ) -> Result<(), String> {
        let Some((actor, _)) = speaker(q.form_id) else {
            return Ok(());
        };
        let seen = &mut self.power;
        if let Some((step, id, message)) = seen.selected.take() {
            if previous.held(CONTROLLER_BUTTON_A)
                && !matches!(v.overlay, AppOverlay::MessageBox(m) if m.record_id == Some(message))
            {
                println!(
                    "[power] f={frame} {} QOBJ={step} control={id:08X} actor={actor:08X} ITXT=1",
                    q.edid
                );
                seen.pending = Some((step, id, frame));
            }
        }
        match v.overlay {
            AppOverlay::MessageBox(m) => {
                if let Some((step, id, message, row)) = offer(v, q, m)? {
                    if m.selected == row {
                        seen.selected = Some((step, id, message));
                    }
                }
            }
            AppOverlay::Dialogue(s)
                if s.talking_activator_ref == Some(PANEL) && s.current_info_id != seen.line =>
            {
                if s.speaker_ref_id != actor {
                    return Err("Wrong battle speaker on the main control panel".into());
                }
                if let Some(id) = s.current_info_id {
                    seen.greeting.get_or_insert(id);
                    if id == 0x179155
                        && previous.held(CONTROLLER_BUTTON_A)
                        && seen.line == Some(0x1554d6)
                    {
                        seen.east_reply = true;
                    }
                }
                seen.line = s.current_info_id;
                println!(
                    "[power] f={frame} actor={actor:08X} INFO={:X?} offers={:X?}",
                    seen.line,
                    s.choices
                        .iter()
                        .filter_map(|c| c.info_form_id)
                        .collect::<Vec<_>>()
                );
            }
            _ => {}
        }
        if let Some((step, id, start)) = seen.pending {
            let receipt = if step == 10 {
                var(v, "bOverrideChipInstalled")
            } else {
                let result = if step == 20 {
                    var(v, "bSecuritronVaultActive")
                } else {
                    var(v, "bGeneratorsDestroyed")
                };
                result
                    && active(v, q.form_id, 30)
                    && v.rpg.completed_objectives.contains(&(q.form_id, step))
                    && v.rpg.destroyed_refs.contains(&id)
                    && v.rpg.unlocked_refs.contains(&0x133899)
            };
            if receipt {
                println!(
                    "[power] f={frame} {} script acknowledged {id:08X} after input at {start}",
                    q.edid
                );
                if step == 10 {
                    seen.installed = true;
                } else {
                    seen.powered = true;
                }
                seen.pending = None;
            } else if frame > start + 90 {
                return Err(format!("No original script result at {id:08X}"));
            }
        }
        if active(v, q.form_id, 20) || active(v, q.form_id, 25) {
            let outcome = match (q.form_id, seen.greeting) {
                (HOUSE, Some(0x1554d8)) => active(v, HOUSE, 20),
                (INDEPENDENT, Some(0x1554d6)) => seen.east_reply && active(v, INDEPENDENT, 20),
                (INDEPENDENT, Some(0x15e496)) => active(v, INDEPENDENT, 25),
                _ => false,
            };
            if !seen.installed || !outcome {
                return Err(
                    "Power assignment without the matching panel and dialogue receipt".into(),
                );
            }
        }
        if active(v, q.form_id, 30) && !seen.powered {
            return Err("Dam exit without the matching switch receipt".into());
        }
        Ok(())
    }
}

#[test]
fn controller_binding_and_upgrade_distinguish_the_two_switches() {
    assert!(controls(HOUSE, MR_HOUSE, 3, true, 10, false));
    assert!(!controls(HOUSE, YES_MAN, 3, true, 10, false));
    assert!(!controls(INDEPENDENT, YES_MAN, 3, true, 20, true));
    assert!(controls(HOUSE, MR_HOUSE, 3, true, 20, true));
    assert!(!controls(HOUSE, MR_HOUSE, 3, true, 25, true));
    assert!(controls(INDEPENDENT, YES_MAN, 4, true, 20, true));
    assert!(!controls(INDEPENDENT, YES_MAN, 4, true, 25, true));
    assert!(!controls(INDEPENDENT, YES_MAN, 4, false, 20, true));
    assert!(controls(INDEPENDENT, YES_MAN, 4, false, 25, true));
    assert!(!controls(INDEPENDENT, YES_MAN, 4, false, 25, false));
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    use openbryo_world::script::{
        scda_calls_function, FN_SET_STAGE, FN_SET_TALKING_ACTIVATOR_ACTOR, FN_SHOW_MESSAGE,
    };
    let db = esm.dialogue();
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    for (quest, actor) in [(HOUSE, MR_HOUSE), (INDEPENDENT, YES_MAN)] {
        let q = &esm.quests[&quest];
        let start = q.stages.iter().find(|s| s.index == 10).unwrap();
        assert!(start.result_scripts().any(|s| s.refs.contains(&actor)
            && s.refs.contains(&PANEL)
            && scda_calls_function(&s.bytecode, FN_SET_TALKING_ACTIVATOR_ACTOR)));
        for &(step, id, base, menu) in &COMMANDS {
            let authored = q
                .objectives
                .iter()
                .any(|o| o.index == step && o.target_refs.contains(&id));
            assert_eq!(authored, quest == INDEPENDENT || step != 25);
            let script = &esm.scripts[&esm.resolve_object_script(base).unwrap()];
            assert!(
                script.refs.contains(&menu)
                    && scda_calls_function(&script.bytecode, FN_SHOW_MESSAGE)
            );
            assert!(esm.messages[&menu]
                .buttons
                .get(1)
                .is_some_and(|label| !label.trim().is_empty()));
        }
    }
    assert!(info(0x1554d6)
        .linked_topics
        .contains(&info(0x179155).dial_id));
    for (id, quest, step) in [
        (0x1554d8, HOUSE, 20),
        (0x179155, INDEPENDENT, 20),
        (0x179154, INDEPENDENT, 25),
        (0x15e496, INDEPENDENT, 25),
    ] {
        let line = info(id);
        let mut advances = false;
        for sc in line.result_scripts.iter().chain(&line.end_scripts) {
            super::dialogue::effects(sc, |op, q, n| {
                advances |= op == FN_SET_STAGE && q == quest && n == Some(step)
            });
        }
        assert!(advances, "Missing battle transition {id:08X}");
    }
    for key in [
        "bOverrideChipInstalled",
        "bSecuritronVaultActive",
        "bGeneratorsDestroyed",
    ] {
        assert!(super::super::variable(esm, INDEPENDENT, key).is_ok());
    }
    assert!(super::super::variable(esm, CONTROLLER, "iBattleState").is_ok());
    for &rid in DAM_WEST_ROAD
        .iter()
        .chain(DAM_EAST_ROAD)
        .chain(LEGATE_CAMP_ROAD)
    {
        assert!(
            esm.persistent_positions.contains_key(&rid),
            "Dam/Legate Camp road marker {rid:08X} missing from persistent_positions"
        );
    }
    assert!(
        esm.interior_cells.iter().any(|c| c.form_id == LEGATE_CAMP_TENT),
        "LegateCampTent interior {LEGATE_CAMP_TENT:08X} missing"
    );
    for rid in [
        LEGATE_CAMP_EXT_GATE,
        LEGATE_CAMP_GATE,
        LEGATE_END_TRIGGER,
        OLIVER_INT_DOOR,
        OLIVER_REF,
        CHECKPOINT_EXT_WEST,
        CHECKPOINT_INT_WEST,
        CHECKPOINT_EXT_EAST,
        CHECKPOINT_INT_EAST,
    ] {
        assert!(
            esm.persistent_positions.contains_key(&rid),
            "Battle landmark {rid:08X} missing from persistent_positions"
        );
    }
}
