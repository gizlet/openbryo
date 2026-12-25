//! Each faction can ask for support from Pearl behind a locked gate. Follow the
//! normal entrance and its conversations before asking her for support.
use super::super::evidence::boomer_assignment as assignment;
use super::{active, dist, target, Goal, Vec3, View};
use openbryo_formats::esm::QuestRecord;

const SHACK: u32 = 0x0015_78f1;
const ENTRANCE: u32 = 0x000f_f57a;
const GUARD: u32 = 0x000f_f57c;
const RAQUEL: u32 = 0x000f_f269;
const PEARL: u32 = 0x000f_f26b;
const LOYAL: u32 = 0x000f_f26a;
const VOLARE: u32 = 0x000f_f5df;
const DOCTOR: u32 = 0x000f_f267;
// Unowned, unlocked medical and armory containers in Nellis rooms visited during Volare!
// (NellisMedHut, NellisSchool, NellisBarracks01, NellisHangar1/1b, NellisHangar2).
const NELLIS_ROOM_SUPPLIES: [(u32, u32); 18] = [
    (0x0010_5177, 0x0010_51d1),
    (0x0010_5177, 0x0010_51b3),
    (0x0010_55c5, 0x0017_a6a2),
    (0x0010_2195, 0x0010_21cf),
    (0x0010_2195, 0x0010_840a),
    (0x000f_fcaf, 0x0010_0d27),
    (0x000f_fcaf, 0x0010_0d4e),
    (0x000f_fcaf, 0x0010_1174),
    (0x000f_fcaf, 0x0010_1195),
    (0x0010_8cba, 0x0010_8d0d),
    (0x0010_8cba, 0x0010_8d34),
    (0x0010_8cba, 0x0010_8ee7),
    (0x0010_8cba, 0x0010_8f08),
    (0x0010_5238, 0x0010_5478),
    (0x0010_5238, 0x0010_5461),
    (0x0010_5238, 0x0010_845e),
    (0x0010_5238, 0x0010_5717),
    (0x0010_5238, 0x0010_5716),
];
const PETE: u32 = 0x000f_f26c;
// (actor, successful prompt, minimum Medicine). Low-skill attempts use
// different messages and are never treated as valid operations.
const PATIENTS: [(u32, u32, u8); 3] = [
    (0x0010_09f6, 0x0010_09d0, 40),
    (0x0010_09f5, 0x0010_09fe, 50),
    (0x0010_09f4, 0x0010_09ff, 60),
];

fn request(
    edid: &str,
    running: bool,
    live: impl Fn(i32) -> bool,
    done: impl Fn(i32) -> bool,
    volare: u16,
) -> Option<i32> {
    let (outbound, report) = assignment(edid)?;
    if !running || live(report) || done(report) || volare > 110 {
        return None;
    }
    if edid == "VMQYesMan02" && (live(24) || live(26)) {
        return None;
    }
    if live(outbound) {
        return Some(outbound);
    }
    // First contact (INFO 1050FD) starts Volare, completes 20 and displays
    // optional 28. The pledge (14392C) still accepts that live objective.
    // Continue the work at Nellis before reporting to Yes Man.
    (edid == "VMQYesMan02" && done(20) && live(28) && volare >= 20).then_some(28)
}

pub(super) fn recruitment_step(v: &View<'_>, q: &QuestRecord) -> Option<i32> {
    let (outbound, _) = assignment(&q.edid)?;
    let id = q.form_id;
    if !active(v, id, outbound) && !(q.edid == "VMQYesMan02" && active(v, id, 28)) {
        return None;
    }
    if v.rpg.dead_actors.contains(&PEARL) || v.rpg.dead_actors.contains(&LOYAL) {
        return None;
    }
    // Pearl checks GetQuestRunning for Side Bets. A displayed objective
    // alone can survive a stop or failure.
    let tracked = v.rpg.quests.iter().find(|p| p.quest_id == id);
    let running = !v.rpg.stopped_quests.contains(&id)
        && !v.rpg.failed_quests.contains(&id)
        && !v.rpg.failed_quests.contains(&VOLARE)
        && tracked.map_or(q.flags & 1 != 0, |p| !p.completed);
    request(
        &q.edid,
        running,
        |i| active(v, id, i),
        |i| v.rpg.completed_objectives.contains(&(id, i)),
        v.rpg.quest_stage(VOLARE),
    )
}

pub(in super::super) fn recruiting(v: &View<'_>, q: &QuestRecord) -> bool {
    recruitment_step(v, q).is_some()
}

// Preserve the control room's Science priority. The remaining earned points
// can prepare the clinic skills before Caesar or Yes Man asks about Nellis.
pub(super) fn skill_targets(edid: &str, control_room: bool, recruiting: bool) -> (u8, u8) {
    let medicine =
        edid == "VMS23" || recruiting || (control_room && matches!(edid, "VMQ02" | "VMQYesMan01"));
    (
        if control_room { 85 } else { 80 },
        if medicine { 60 } else { 0 },
    )
}

#[test]
fn clinic_points_follow_science_without_changing_early_allocations() {
    for q in ["VMQ02", "VMQYesMan01"] {
        assert_eq!(skill_targets(q, false, false), (80, 0));
        assert_eq!(skill_targets(q, true, false), (85, 60));
    }
    for q in ["VMQ02", "VMQYesMan02", "VMQHouse3", "VMS23"] {
        assert_eq!(skill_targets(q, false, true), (80, 60));
    }
    assert_eq!(skill_targets("VMQ05", true, false), (85, 0));
    assert_eq!(skill_targets("VMQHouse1", false, false), (80, 0));
}

#[test]
fn only_live_alliance_tasks_authorize_recruitment() {
    let step = |q: &str, running: bool, live: &[i32], done: &[i32], stage| {
        request(
            q,
            running,
            |i| live.contains(&i),
            |i| done.contains(&i),
            stage,
        )
    };
    assert_eq!(step("VMQ02", true, &[20, 22], &[], 0), Some(20));
    assert_eq!(step("VMQ02", true, &[22], &[], 0), None);
    assert_eq!(step("VMQ02", true, &[10, 15], &[], 0), None);
    assert_eq!(step("VMQ02", true, &[25, 22], &[20], 110), None);
    assert_eq!(step("VMQHouse3", true, &[42], &[], 0), None);
    assert_eq!(step("VMQYesMan01", true, &[20], &[], 0), None);
    let yes = "VMQYesMan02";
    assert_eq!(step(yes, true, &[20, 40, 60, 100], &[], 0), Some(20));
    assert_eq!(step(yes, false, &[20], &[], 0), None);
    assert_eq!(step(yes, true, &[28], &[], 20), None);
    assert_eq!(step(yes, true, &[28], &[20], 0), None);
    assert_eq!(step(yes, true, &[28], &[20], 20), Some(28));
    assert_eq!(step(yes, true, &[28], &[20], 110), Some(28));
    assert_eq!(step(yes, true, &[28], &[20], 112), None);
    for unrelated in [22, 24, 26] {
        assert_eq!(step(yes, true, &[unrelated, 28], &[20], 110), None);
    }
    assert_eq!(step(yes, true, &[28], &[20, 22], 110), None);
}

fn local(v: &View<'_>, actor: u32, name: &str) -> Option<f32> {
    let placed = v.esm.persistent_actors.get(&actor)?;
    let script = v.esm.resolve_object_script(placed.base_id)?;
    let slot = v.esm.scripts.get(&script)?.find_var_index(name)?;
    Some(
        v.rpg
            .script_locals
            .get(&(actor, slot))
            .copied()
            .unwrap_or_default(),
    )
}

pub(super) fn prompt(
    v: &View<'_>,
    target: u32,
    m: &crate::MessageBoxState,
) -> Option<super::InputFrame> {
    use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;
    let &(_, message, threshold) = PATIENTS.iter().find(|&&(rid, _, _)| rid == target)?;
    let record = v.esm.messages.get(&message)?;
    if v.rpg.skill(crate::Skill::Medicine) < threshold
        || local(v, target, "PlayerMayAttempt") != Some(1.)
        || !m.matches_record(record)
        || local(v, target, "BoomerHealed") != Some(0.)
    {
        return None;
    }
    let choice = m.button_indices.iter().position(|&id| id == 1)?;
    if m.buttons.get(choice) != record.buttons.get(1) {
        return None;
    }
    if choice == m.selected {
        println!("[route] clinic patient={target:08X} message={message:08X} skill={threshold}");
    }
    Some(super::row(m.selected, choice, CONTROLLER_BUTTON_A))
}

#[derive(Default)]
pub(super) struct Nellis {
    passed_shack: bool,
    pub(super) lake: super::lake::Lake,
    last: Option<(u16, i32, u32)>,
    lecture_idle: f32,
    lecture_line: Option<(u32, u8)>,
}

impl Nellis {
    /// Interrupting the lecture cancels the tour. Remain in the museum
    /// until the actor's last SayToDone releases the conversation.
    pub(super) fn listening(&mut self, v: &View<'_>, dt: f32) -> Result<bool, String> {
        let Some(w) = v.world else { return Ok(false) };
        let Some((i, actor)) = w
            .runtimes
            .iter()
            .enumerate()
            .find(|(_, a)| a.form_id == PETE && a.is_alive_active())
        else {
            return Ok(false);
        };
        let q = v
            .esm
            .find_quest_by_edid("VFreeformNellis")
            .ok_or("Missing Nellis dialogue")?;
        let var = |name| {
            super::super::variable(v.esm, q.form_id, name)
                .map(|key| v.rpg.script_locals.get(&key).copied().unwrap_or_default())
        };
        let lecture = var("iPeteLecture")?;
        let line = w
            .director
            .current_scene_line
            .as_ref()
            .filter(|l| l.started && l.speaker_ref_id == PETE);
        if lecture == 0. && line.is_none() {
            self.lecture_idle = 0.;
            self.lecture_line = None;
            return Ok(false);
        }
        if let Some(l) = line {
            let key = (l.info_form_id, l.response_num);
            if self.lecture_line != Some(key) {
                let topic = v
                    .esm
                    .dialogue()
                    .topics
                    .get(&l.topic_id)
                    .map(|t| t.edid.as_str());
                println!(
                    "[route] museum topic={topic:?} info={:08X} response={}",
                    l.info_form_id, l.response_num
                );
                self.lecture_line = Some(key);
                self.lecture_idle = 0.;
            }
        }
        if self.lecture_idle == 0.
            || (self.lecture_idle / 10.).floor() != ((self.lecture_idle + dt) / 10.).floor()
        {
            println!(
                "[route] lecture={lecture} oral={} heard={} position={:?} ai={:?}",
                var("iOralTradition")?,
                var("iHeardStory")?,
                actor.pos,
                w.radiant.actor_snapshot(i)
            );
        }
        self.lecture_idle += dt;
        if self.lecture_idle > 90. {
            return Err(format!(
                "No new museum response in 90s, lecture={lecture}, last={:?}, Pete at {:?}",
                self.lecture_line, actor.pos
            ));
        }
        Ok(true)
    }

    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        mission: &QuestRecord,
    ) -> Result<Option<(u32, Goal)>, String> {
        let Some(w) = v.world else { return Ok(None) };
        if !recruiting(v, mission) {
            return Ok(None);
        }
        let story = v
            .esm
            .find_quest_by_edid("VMS15")
            .ok_or("Missing Volare quest")?;
        let stage = v.rpg.quest_stage(story.form_id);
        let objective = [55, 50, 45, 43, 42, 40, 35, 30, 25]
            .into_iter()
            .find(|&i| active(v, story.form_id, i))
            .unwrap_or(0);
        let fame = v
            .esm
            .find_reputation_by_edid("RepNVBoomer")
            .and_then(|rep| v.rpg.reputations.get(&rep.form_id))
            .map_or(0, |&(fame, _)| fame as u32);
        if self.last != Some((stage, objective, fame)) {
            self.last = Some((stage, objective, fame));
            println!(
                "[route] VMS15 stage={stage} objective={objective} fame={fame} equipment={:?}",
                v.rpg.equipped_weapon_ammo_status(v.esm)
            );
        }
        let approach = |rid| target(v, rid, false, false).map(|(g, _)| (rid, g));
        if stage < 20 {
            if w.scene.is_interior || w.world_edid != "WastelandNV" {
                return Ok(None);
            }
            if v.rpg.is_ref_enabled(v.esm, ENTRANCE) {
                if !self.passed_shack {
                    let marker = v
                        .esm
                        .find_map_marker_by_id(SHACK)
                        .ok_or("Missing Fields' Shack marker")?;
                    let p = Vec3::from_array(marker.pos);
                    if dist(w.player.foot_pos, p) >= 1200. {
                        return Ok(Some((SHACK, Goal::Reach(p))));
                    }
                    self.passed_shack = true;
                }
                let gate = v
                    .esm
                    .persistent_positions
                    .get(&ENTRANCE)
                    .ok_or("Missing Boomer entrance trigger")?;
                return Ok(Some((ENTRANCE, Goal::Reach(Vec3::from_array(*gate)))));
            }
            // The trigger enables the guard. His greeting enables Raquel,
            // whose offered introduction starts the game's escort to Pearl.
            let q = v
                .esm
                .find_quest_by_edid("VFreeformNellis")
                .ok_or("Missing base dialogue")?;
            let intro = super::super::variable(v.esm, q.form_id, "iNellisFrontGateStart")?;
            if v.rpg.script_locals.get(&intro).copied().unwrap_or_default() == 0. {
                return Ok(approach(RAQUEL).or_else(|| approach(GUARD)));
            }
            return Ok(None);
        }
        // After Volare's final conversation, reopen Pearl's dialogue for
        // the pledge. Side Bets now points at Yes Man's optional ignore reply.
        if stage == 110 && mission.edid == "VMQYesMan02" && active(v, mission.form_id, 28) {
            return Ok(approach(PEARL));
        }
        let Some(task) = story
            .objectives
            .iter()
            .find(|o| o.index == objective && active(v, story.form_id, o.index))
        else {
            return Ok(None);
        };
        let offered = v
            .rpg
            .eligible_quest_targets(v.esm, task, w.scene.cell_form_id);
        let room_supply = w.scene.cell_form_id.and_then(|cell| {
            NELLIS_ROOM_SUPPLIES.iter().find_map(|&(scell, cid)| {
                (scell == cell
                    && w.scene
                        .containers
                        .iter()
                        .any(|c| c.form_id == cid && c.lock.is_none())
                    && !v
                        .rpg
                        .container_contents
                        .get(&cid)
                        .is_some_and(Vec::is_empty))
                .then_some(cid)
            })
        });
        let rid = match objective {
            25 => {
                let side = v
                    .esm
                    .find_quest_by_edid("VFreeformNellis")
                    .ok_or("Missing Nellis dialogue")?;
                let access = super::super::variable(v.esm, side.form_id, "iMedicineManActive")?;
                let medicine = v.rpg.skill(crate::Skill::Medicine);
                let next_patient = PATIENTS.iter().find(|&&(actor, _, need)| {
                    medicine >= need
                        && local(v, actor, "BoomerHealed") == Some(0.)
                        && !v.rpg.dead_actors.contains(&actor)
                });
                if offered.contains(&DOCTOR)
                    && v.rpg
                        .script_locals
                        .get(&access)
                        .copied()
                        .unwrap_or_default()
                        == 0.
                {
                    DOCTOR
                } else if let Some(&(patient, _, _)) =
                    next_patient.filter(|_| offered.contains(&DOCTOR))
                {
                    patient
                } else if let Some(supply) = room_supply {
                    supply
                } else if offered.contains(&PETE) {
                    PETE
                } else if offered.contains(&RAQUEL) {
                    RAQUEL
                } else {
                    return Err(format!(
                        "No available Boomer assistance task, fame={fame} targets={offered:?}"
                    ));
                }
            }
            30 | 35 | 42 | 43 | 55 => {
                if let Some(supply) = room_supply {
                    supply
                } else {
                    return Ok(offered.into_iter().find_map(approach));
                }
            }
            40 | 45 | 50 => return self.lake.goal(v, story.form_id, objective, &offered),
            _ => return Ok(None),
        };
        Ok(approach(rid))
    }
}

pub(super) fn dialogue_priority(topic: &str) -> u8 {
    match topic {
        "VFreeformNellisNellisPearlTopic012" => 16,
        "VFreeformNellisNellisRaquelTopic000"
        | "VMS15NellisPearlTopic000"
        | "VFreeformNellisNellisPearlTopic001"
        | "VFreeformNellisNellisPearlTopic005"
        | "VFreeformNellisNellisLoyalTopic006"
        | "VFreeformNellisNellisLoyalTopic020"
        | "VFreeformNellisNellisLoyalTopic022"
        | "VFreeformNellisNellisLoyalTopic025"
        | "VFreeformNellisNellisLoyalTopic013"
        | "VFreeformNellisNellisJackTopic014"
        | "VFreeformNellisNellisJackTopic039"
        | "VFreeformNellisNellisPearlTopic010"
        | "VFreeformNellisNellisPearlTopic016" => 14,
        "VFreeformNellisNellisArgyllTopic001" | "VFreeformNellisNellisArgyllTopic003" => 12,
        // Each mural question is SayOnce. Prefer a successful check about
        // the subject, then the available positive non-skill response.
        _ => match topic.strip_prefix("VFreeformNellisNellisPeteTopic") {
            Some("001" | "005") => 12,
            Some("019" | "023" | "031" | "035" | "039" | "043") => 15,
            Some(
                "010" | "011" | "012" | "013" | "014" | "015" | "018" | "022" | "030" | "034"
                | "038" | "042",
            ) => 10,
            _ => 0,
        },
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert!(esm.find_map_marker_by_id(SHACK).is_some());
    assert!(esm.persistent_positions.contains_key(&ENTRANCE));
    for actor in [GUARD, RAQUEL, PEARL, LOYAL, DOCTOR, PETE] {
        assert!(esm.persistent_actors.contains_key(&actor));
    }
    let quest = esm.find_quest_by_edid("VMS15").unwrap();
    assert_eq!(quest.form_id, VOLARE);
    assert!(quest
        .objectives
        .iter()
        .any(|o| o.index == 25 && o.target_refs.contains(&DOCTOR)));
    for (actor, prompt, _) in PATIENTS {
        let npc = &esm.persistent_actors[&actor];
        let script = &esm.scripts[&esm.resolve_object_script(npc.base_id).unwrap()];
        assert!(script.find_var_index("BoomerHealed").is_some());
        assert!(script.find_var_index("PlayerMayAttempt").is_some());
        assert!(esm.messages[&prompt]
            .buttons
            .get(1)
            .is_some_and(|text| !text.trim().is_empty()));
    }
    let perk = esm.find_perk_by_edid("Educated").unwrap();
    assert_eq!(perk.min_level, 4);
    assert!(perk.entries.iter().any(|e| matches!(e.kind, openbryo_formats::esm::PerkEntryKind::EntryPoint{entry_point: 10, function: 2, value} if value == 2.)));
    let db = esm.dialogue();
    let pledge = db.infos.iter().find(|i| i.form_id == 0x14392c).unwrap();
    assert!(esm.find_map_marker_by_id(0x13a66a).is_some());
    for (id, quest, objective, speaker) in [
        (0x157c20, 0x157322, 22, 0x16a21e),
        (0x1529c9, 0x129d14, 25, 0x121ff0),
    ] {
        let answer = db.infos.iter().find(|i| i.form_id == id).unwrap();
        assert!(answer.allows_speaker(esm.persistent_actors[&speaker].base_id));
        assert!(esm.quests[&quest]
            .objectives
            .iter()
            .any(|o| { o.index == objective && o.target_refs.contains(&speaker) }));
        let mut credit = false;
        for script in answer.result_scripts.iter().chain(&answer.end_scripts) {
            super::dialogue::effects(script, |op, q, index| {
                credit |= op == openbryo_world::script::FN_SET_OBJECTIVE_COMPLETED
                    && q == quest
                    && index == Some(objective);
            });
        }
        assert!(credit);
    }
    assert!(db.infos.iter().any(|i| i.form_id == 0x157c20
        && i.conditions.iter().any(|c| {
            c.func_id == openbryo_formats::esm::CTDA_GET_GLOBAL_VALUE
                && c.param1 == 0x132f38
                && c.comp_val == 1.
                && c.cmp_op() == 0
        })));
    let offered = |qid, index| {
        pledge.conditions.iter().any(|c| {
            c.func_id == openbryo_formats::esm::CTDA_GET_OBJECTIVE_DISPLAYED
                && c.param1 == qid
                && c.param2 == index
                && c.comp_val == 1.
        })
    };
    for (edid, outbound, report, excluded) in [
        ("VMS23", 10, 30, 35),
        ("VMQHouse3", 40, 45, 42),
        ("VMQ02", 20, 25, 22),
        ("VMQYesMan02", 20, 22, 26),
    ] {
        assert_eq!(assignment(edid), Some((outbound, report)));
        let mission = esm.find_quest_by_edid(edid).unwrap();
        assert!(offered(mission.form_id, outbound as u32));
        assert!(!offered(mission.form_id, report as u32));
        assert!(!offered(mission.form_id, excluded));
        if edid == "VMQYesMan02" {
            assert!(offered(mission.form_id, 28));
            let contact = db.infos.iter().find(|i| i.form_id == 0x1050fd).unwrap();
            let mut effects = vec![];
            for script in contact.result_scripts.iter().chain(&contact.end_scripts) {
                super::dialogue::effects(script, |op, quest, index| {
                    effects.push((op, quest, index))
                });
            }
            use openbryo_world::script::{
                FN_SET_OBJECTIVE_COMPLETED, FN_SET_OBJECTIVE_DISPLAYED, FN_SET_STAGE,
            };
            assert!(effects.contains(&(FN_SET_STAGE, VOLARE, Some(20))));
            assert!(effects.contains(&(FN_SET_OBJECTIVE_COMPLETED, mission.form_id, Some(20))));
            assert!(effects.contains(&(FN_SET_OBJECTIVE_DISPLAYED, mission.form_id, Some(28))));
            assert!(!effects.contains(&(FN_SET_OBJECTIVE_DISPLAYED, mission.form_id, Some(22))));
        }
        assert!(mission
            .objectives
            .iter()
            .any(|o| o.index == outbound && o.target_refs.contains(&PEARL)));
        let mut completes = false;
        let mut displays = false;
        for script in pledge.result_scripts.iter().chain(&pledge.end_scripts) {
            super::dialogue::effects(script, |op, quest, index| {
                if quest == mission.form_id {
                    completes |= op == openbryo_world::script::FN_SET_OBJECTIVE_COMPLETED
                        && index == Some(outbound);
                    displays |= op == openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED
                        && index == Some(report);
                }
            });
        }
        assert!(
            completes && displays,
            "Missing offered Pearl pledge for {edid}"
        );
    }
    for id in [
        0x1048b4, 0xff779, 0x1050fd, 0x1050fe, 0x14392c, 0x1050ea, 0x100a79, 0x100623, 0x105202,
        0x105201, 0x1051fe, 0x107add, 0x107ae7, 0x100622, 0xffca5,
    ] {
        let info = db.infos.iter().find(|i| i.form_id == id).unwrap();
        let topic = &db.topics[&info.dial_id];
        assert!(
            dialogue_priority(&topic.edid) > 0,
            "Missing dialogue priority for {}",
            topic.edid
        );
    }
}
