//! Pick ordinary pad actions for the currently selected QA objective. All
//! positions, door hops, live actors and available choices come from the view.
use super::super::{
    combat::Combat,
    nav::{dist, Goal, Nav},
};
use super::{active, AppOverlay, Evidence, InputFrame, Plan, Route, View};
use crate::{CharGenHookRequest, DialogueSession, Skill, Vec3};
use openbryo_formats::esm::{
    eval_conditions_with_esm, CompiledScript, DialogueInfo, QuestObjective, QuestRecord,
    QUEST_STAGE_FAIL,
};
use openbryo_gfx::sdl::*;
use openbryo_world::{
    portal::PortalNode,
    script::{
        FN_COMPLETE_QUEST, FN_FAIL_QUEST, FN_SET_OBJECTIVE_COMPLETED, FN_SET_OBJECTIVE_DISPLAYED,
        FN_SET_STAGE, FN_START_QUEST,
    },
};

#[derive(Default)]
pub(super) struct Pilot {
    nav: Nav,
    combat: Combat,
    delay: f32,
    waiting: f32,
    goal: Option<(u32, i32, u32)>,
}

fn row(current: usize, wanted: usize, accept: i32) -> InputFrame {
    InputFrame::press(match current.cmp(&wanted) {
        std::cmp::Ordering::Less => CONTROLLER_BUTTON_DPAD_DOWN,
        std::cmp::Ordering::Greater => CONTROLLER_BUTTON_DPAD_UP,
        std::cmp::Ordering::Equal => accept,
    })
}

/// Read only constant quest arguments from statement-level INFO result metadata.
/// `OP_REF` carries a reference index in place of a length. Never search raw
/// byte windows for opcodes, since a number inside an unrelated payload can match.
fn effects(script: &CompiledScript, mut visit: impl FnMut(u16, u32, Option<i32>)) {
    let mut code = script.bytecode.as_slice();
    while let [a, b, c, d, rest @ ..] = code {
        let op = u16::from_le_bytes([*a, *b]);
        if op == 0x001c {
            code = rest;
            continue;
        }
        let Some((args, next)) = rest.split_at_checked(u16::from_le_bytes([*c, *d]) as usize)
        else {
            break;
        };
        code = next;
        if !matches!(
            op,
            FN_SET_STAGE
                | FN_SET_OBJECTIVE_COMPLETED
                | FN_SET_OBJECTIVE_DISPLAYED
                | FN_START_QUEST
                | FN_COMPLETE_QUEST
                | FN_FAIL_QUEST
        ) {
            continue;
        }
        let [_, _, b'r', lo, hi, tail @ ..] = args else {
            continue;
        };
        let index = u16::from_le_bytes([*lo, *hi]) as usize;
        let Some(&id) = index.checked_sub(1).and_then(|i| script.refs.get(i)) else {
            continue;
        };
        let number = match tail {
            [b'n', n0, n1, n2, n3, ..] => Some(i32::from_le_bytes([*n0, *n1, *n2, *n3])),
            _ => None,
        };
        visit(op, id, number);
    }
}

fn score(info: &DialogueInfo, view: &View<'_>, plan: &Plan, current: u32) -> Option<u8> {
    let mut rank = if info.quest_id == current { 3 } else { 1 };
    let mut reject = false;
    let mut other_route = false;
    let mut advances = false;
    for script in info.result_scripts.iter().chain(&info.end_scripts) {
        effects(script, |op, id, number| {
            let Some(q) = view.esm.quests.get(&id) else {
                return;
            };
            let failure = op == FN_FAIL_QUEST
                || (op == FN_SET_STAGE
                    && q.stages.iter().any(|s| {
                        Some(i32::from(s.index)) == number && s.flags & QUEST_STAGE_FAIL != 0
                    }));
            let on_path = plan.quests.contains(&id);
            if failure {
                reject |= on_path;
                return;
            }
            if !on_path {
                other_route |= matches!(q.edid.as_str(), "VMS16" | "VMS16b") && plan.route.local()
                    || plan.battles.iter().any(|(_, battle)| *battle == id);
            } else if id == current {
                advances = true;
                // During the good branch collect help before telling Ringo to start.
                if plan.route == Route::Goodsprings
                    && op == FN_SET_STAGE
                    && number == Some(65)
                    && [20, 30, 40, 45]
                        .iter()
                        .any(|&i| !view.rpg.completed_objectives.contains(&(id, i)))
                {
                    reject = true;
                }
                if plan.route == Route::Goodsprings
                    && op == FN_SET_OBJECTIVE_DISPLAYED
                    && matches!(number, Some(20 | 30 | 40 | 45))
                {
                    rank = rank.max(10);
                }
                rank = rank.max(match op {
                    FN_SET_OBJECTIVE_COMPLETED => 9,
                    FN_SET_STAGE | FN_COMPLETE_QUEST => 8,
                    _ => 6,
                });
            } else {
                rank = rank.max(4);
            }
        });
    }
    // Several INFO results branch over House and Independent outcomes in
    // the same script. The VM decides which branch actually applies.
    (!reject && (!other_route || advances)).then_some(rank)
}

fn conversation(
    view: &View<'_>,
    plan: &Plan,
    id: u32,
    s: &DialogueSession,
) -> Result<InputFrame, String> {
    if s.current_page + 1 < s.current_pages.len() || s.choices.is_empty() {
        return Ok(InputFrame::press(CONTROLLER_BUTTON_A));
    }
    let dialogue = view.esm.dialogue();
    let next = s
        .choices
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            if c.is_continue_followup {
                return Some((i, 100));
            }
            if c.is_barter_shortcut || c.skill_check.is_some_and(|k| !k.passed) {
                return None;
            }
            let topic = dialogue.topics.get(&c.dial_id);
            if topic.is_some_and(|t| t.edid.to_ascii_lowercase().contains("debug")) {
                return None;
            }
            if !c.is_goodbye && s.visited_dials.contains(&c.dial_id) {
                return None;
            }
            let Some(info) = c.info_idx.and_then(|index| dialogue.infos.get(index)) else {
                return c.is_goodbye.then_some((i, 0));
            };
            let mut rank = score(info, view, plan, id)?;
            // Menus can lead to a second topic before any quest result is attached.
            for linked in &info.linked_topics {
                for &index in dialogue.topic_infos.get(linked).into_iter().flatten() {
                    if let Some(value) = score(&dialogue.infos[index], view, plan, id) {
                        rank = rank.max(value.saturating_sub(2));
                    }
                }
            }
            if c.is_goodbye && rank <= 3 {
                rank = 0;
            }
            Some((i, rank))
        })
        .max_by_key(|&(i, rank)| (rank, std::cmp::Reverse(i)))
        .map(|(i, _)| i)
        .ok_or_else(|| {
            format!(
                "No eligible dialogue choice for {} in {}",
                s.speaker_edid, view.esm.quests[&id].edid
            )
        })?;
    if next == s.selected {
        println!(
            "[route] speaker={} INFO={:?} choice={next}",
            s.speaker_edid, s.choices[next].info_form_id
        );
    }
    Ok(row(s.selected, next, CONTROLLER_BUTTON_A))
}

/// Named openers cover cases where a quest only appears after the first
/// conversation. These are pointers into QOBJ, never coordinates or stage writes.
fn objective<'a>(v: &View<'a>, q: &'a QuestRecord) -> Option<&'a QuestObjective> {
    let visible = |o: &&QuestObjective| active(v, q.form_id, o.index) && !o.target_refs.is_empty();
    let order: &[i32] = match q.edid.as_str() {
        "VMS16" => &[70, 65, 10, 20, 30, 40, 45, 50, 60, 5],
        "VMS16b" => &[70, 10, 15, 20, 60],
        "VMQ01" => &[60, 50, 40, 30, 20],
        _ => &[],
    };
    for index in order {
        if let Some(o) = q
            .objectives
            .iter()
            .filter(visible)
            .find(|o| o.index == *index)
        {
            return Some(o);
        }
    }
    if let Some(o) = q.objectives.iter().filter(visible).max_by_key(|o| o.index) {
        return Some(o);
    }
    let index = match q.edid.as_str() {
        "VMS16" | "VMQHouse1" => 5,
        "VMS16b" => 20,
        "VMQ01" | "VMS23" => 30,
        "VMQTops" => 10,
        "VMQ02" => 1,
        "VMQYesMan01" => {
            return v
                .esm
                .find_quest_by_edid("VMQYesManFailsafe")?
                .objectives
                .iter()
                .find(|o| o.index == 5)
        }
        _ => return None,
    };
    q.objectives.iter().find(|o| o.index == index)
}

fn target(v: &View<'_>, id: u32, attack: bool) -> Option<(Goal, f32)> {
    let w = v.world?;
    let scene = &w.scene;
    let foot = w.player.foot_pos;
    if !v.rpg.is_ref_enabled(v.esm, id) || v.rpg.dead_actors.contains(&id) {
        return None;
    }
    if let Some((i, rt)) = w
        .runtimes
        .iter()
        .enumerate()
        .find(|(_, rt)| rt.form_id == id && rt.is_alive_active())
    {
        let goal = if attack || rt.hostile {
            Goal::Shoot(rt.world_aabb.center())
        } else {
            Goal::Actor(i)
        };
        return Some((goal, dist(foot, rt.pos)));
    }
    if let Some((i, d)) = scene
        .doors
        .iter()
        .enumerate()
        .find(|(_, d)| d.form_id == id)
    {
        return Some((Goal::Door(i), dist(foot, d.pos)));
    }
    if let Some((i, a)) = scene
        .activators
        .iter()
        .enumerate()
        .find(|(_, a)| a.form_id == id)
    {
        return Some((Goal::Activator(i), dist(foot, a.pos)));
    }
    if let Some(t) = scene.triggers.iter().find(|t| t.form_id == id) {
        return Some((Goal::Reach(t.pos), dist(foot, t.pos)));
    }
    if let Some(m) = scene.markers.iter().find(|m| m.form_id == id) {
        return Some((Goal::Reach(m.pos), dist(foot, m.pos)));
    }
    let here = PortalNode::from_scene(scene, v.esm)?;
    let (there, pos) = if let Some(a) = v.rpg.world_actors.get(id) {
        if a.is_dead {
            return None;
        }
        (
            PortalNode::from_cell_id(v.esm, a.cell_id)?,
            Vec3::from_array(a.pos),
        )
    } else if let Some(a) = v.esm.persistent_actors.get(&id) {
        (
            PortalNode::from_owner(v.esm, a.home_owner)?,
            Vec3::from_array(a.home_pos),
        )
    } else {
        (
            PortalNode::from_owner(v.esm, *v.esm.door_owners.get(&id)?)?,
            Vec3::from_array(*v.esm.persistent_positions.get(&id)?),
        )
    };
    if here == there {
        return Some((Goal::Reach(pos), dist(foot, pos)));
    }
    let path = w.radiant.portal_graph.as_ref()?.find_portal_path_nodes(
        here,
        there,
        Some(foot),
        Some(pos),
    )?;
    let hop = path.first()?;
    let door = scene
        .doors
        .iter()
        .position(|d| d.form_id == hop.door_ref_id)
        .map(Goal::Door)
        .unwrap_or(Goal::Reach(hop.door_pos));
    Some((door, dist(foot, hop.door_pos)))
}

impl Pilot {
    pub(super) fn decide(
        &mut self,
        plan: &Plan,
        proof: &Evidence,
        v: &View<'_>,
        dt: f32,
    ) -> Result<Option<InputFrame>, String> {
        if !proof.chapter {
            if let AppOverlay::CharGen(cg) = v.overlay {
                if plan.route == Route::Goodsprings
                    && matches!(cg.hook_mode, Some(CharGenHookRequest::TagSkills { .. }))
                {
                    let wanted = [
                        Skill::Explosives.index(),
                        Skill::Barter.index(),
                        Skill::Speech.index(),
                    ];
                    let next = (0..Skill::COUNT)
                        .find(|i| cg.tag_skills[*i] && !wanted.contains(i))
                        .or_else(|| wanted.into_iter().find(|&i| !cg.tag_skills[i]));
                    return Ok(Some(
                        next.map_or(InputFrame::press(CONTROLLER_BUTTON_X), |i| {
                            row(cg.skill_selected, i, CONTROLLER_BUTTON_A)
                        }),
                    ));
                }
            }
            return Ok(None);
        }
        let Some(&id) = plan.quests.get(proof.index) else {
            return Ok(matches!(v.overlay, AppOverlay::None).then_some(InputFrame::default()));
        };
        let Some(w) = v.world else {
            return Err("No world after chapter".into());
        };
        match v.overlay {
            AppOverlay::Dialogue(s) => return conversation(v, plan, id, s).map(Some),
            AppOverlay::None => {}
            _ => return Ok(None),
        }
        self.delay -= dt;
        if self.delay > 0.0 || v.dialogue_camera || w.director.player_controls.movement_disabled {
            return Ok(Some(InputFrame::default()));
        }
        let q = &v.esm.quests[&id];
        let obj = objective(v, q);
        let threat = w
            .runtimes
            .iter()
            .filter(|a| a.hostile && a.is_alive_active() && dist(a.pos, w.player.foot_pos) < 1000.)
            .min_by(|a, b| {
                dist(a.pos, w.player.foot_pos).total_cmp(&dist(b.pos, w.player.foot_pos))
            })
            .map(|rt| (rt.form_id, Goal::Shoot(rt.world_aabb.center())));
        let candidate = threat.or_else(|| {
            let o = obj?;
            let attack = matches!(
                (plan.route, o.index),
                (Route::Powder, 10 | 70) | (Route::Goodsprings, 70)
            );
            let ctx = o
                .target_conditions
                .iter()
                .any(|(_, c)| !c.is_empty())
                .then(|| {
                    v.rpg
                        .build_condition_context(0, None, false, w.scene.cell_form_id)
                });
            o.target_refs
                .iter()
                .filter_map(|&rid| {
                    if let Some(ctx) = &ctx {
                        if !o.target_conditions.iter().any(|(target, conditions)| {
                            *target == rid && eval_conditions_with_esm(conditions, ctx, v.esm)
                        }) {
                            return None;
                        }
                    }
                    target(v, rid, attack).map(|(g, d)| (rid, g, d))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(rid, g, _)| (rid, g))
        });
        let Some((rid, goal)) = candidate else {
            self.waiting += dt;
            if self.waiting > 30.0 {
                return Err(format!(
                    "No reachable {} objective stage={} QOBJ={:?} QSTA={:?}",
                    q.edid,
                    v.rpg.quest_stage(id),
                    obj.map(|o| o.index),
                    obj.map(|o| &o.target_refs)
                ));
            }
            return Ok(Some(InputFrame::default()));
        };
        self.waiting = 0.;
        let key = (id, obj.map_or(-1, |o| o.index), rid);
        if self.goal != Some(key) {
            println!("[route] {} QOBJ={} QSTA={rid:08X} {goal:?}", q.edid, key.1);
            self.goal = Some(key);
        }
        let mut pad = self.nav.approach(v, goal, dt)?;
        if matches!(goal, Goal::Shoot(_)) {
            pad = self.combat.engage(v, pad, dt)?;
        }
        if pad.held(CONTROLLER_BUTTON_A) {
            self.delay = 0.65;
        }
        Ok(Some(pad))
    }
}
