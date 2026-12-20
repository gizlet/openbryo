//! Pick ordinary pad actions for the currently selected QA objective. All
//! positions, door hops, live actors and available choices come from the view.
use super::super::{
    combat::Combat,
    nav::{dist, Goal, Nav},
};
use super::{active, AppOverlay, Evidence, InputFrame, Plan, Route, View};
use crate::{CharGenHookRequest, DialogueSession, LootSource, Skill, Vec3};
use openbryo_formats::esm::{
    eval_conditions_with_esm, CompiledScript, DialogueInfo, QuestObjective, QuestRecord,
    QUEST_STAGE_FAIL,
};
use openbryo_gfx::sdl::*;
use openbryo_world::{
    portal::PortalNode,
    rpg::ActorAiState,
    script::{
        scda_calls_function, FN_COMPLETE_QUEST, FN_FAIL_QUEST, FN_SET_OBJECTIVE_COMPLETED,
        FN_SET_OBJECTIVE_DISPLAYED, FN_SET_STAGE, FN_SHOW_BARTER_MENU, FN_SHOW_REPAIR_MENU,
        FN_START_QUEST,
    },
};

#[derive(Default)]
pub(super) struct Pilot {
    nav: Nav,
    combat: Combat,
    delay: f32,
    waiting: f32,
    attempts: usize,
    vats_wait: f32,
    level_menu_attempts: u8,
    bought_supplies: bool,
    heal_item: Option<u32>,
    last_meal: f32,
    primm_leg: usize,
    highway_leg: usize,
    novac_leg: usize,
    motel_leg: usize,
    witness_room: Option<u32>,
    first_exit: Option<Vec3>,
    rescue_cell: Option<u32>,
    rescue_walk: Vec<Vec3>,
    returning_to_town: bool,
    left_exit: bool,
    primm_approach: Option<Vec<(u32, Vec3)>>,
    last_terminal: Option<(u32, u32, usize)>,
    pub(super) goal: Option<(u32, i32, u32)>,
}

// Novac's caravan approach leads into the motel parking lot, east of the
// fence around the pool. Both are named persistent XMarker references.
const MOTEL: [u32; 2] = [0x0016_50b0, 0x000b_af5e];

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
        if [
            FN_SHOW_BARTER_MENU,
            FN_SHOW_REPAIR_MENU,
            openbryo_world::script::FN_SHOW_CARAVAN_MENU,
            openbryo_world::script::FN_SHOW_BLACKJACK_MENU_PARAMS,
            openbryo_world::script::FN_SHOW_ROULETTE_MENU_PARAMS,
            openbryo_world::script::FN_SHOW_SLOT_MACHINE_MENU_PARAMS,
        ]
        .iter()
        .any(|&op| scda_calls_function(&script.bytecode, op))
        {
            return None;
        }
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
                if plan.route == Route::Goodsprings
                    && op == FN_SET_OBJECTIVE_COMPLETED
                    && number
                        .is_some_and(|i| matches!(i, 20 | 30 | 40 | 45) && !active(view, id, i))
                {
                    reject = true;
                }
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
    // Some versions of the dialogue overlay expose named linked INFOs even
    // after a failed condition. A visible row alone cannot authorize a branch.
    let mut ctx = view.rpg.build_condition_context_for_actor(
        view.esm,
        s.speaker_base_id,
        s.speaker_race_id,
        s.speaker_is_creature,
        s.cell_form_id,
    );
    ctx.speaker_ref_id = s.speaker_ref_id;
    let eligible = |i: &DialogueInfo| {
        i.speaker_id.is_none_or(|id| id == s.speaker_base_id)
            && eval_conditions_with_esm(&i.conditions, &ctx, view.esm)
    };
    let target = objective(view, &view.esm.quests[&id]);
    // A completed objective often leaves the speaker at the top-level menu.
    // Prefer closing it once the next task points elsewhere, while still
    // allowing an immediate follow-up that advances the route.
    // Some targets force a greeting even when their quest is to fight them.
    // Resolve that conversation using only displayed, eligible choices.
    let combat_target = target.is_some_and(|o| {
        matches!(
            (plan.route, o.index),
            (Route::Powder, 10 | 70) | (Route::Goodsprings, 70)
        ) && o.target_refs.contains(&s.speaker_ref_id)
    });
    let leave = combat_target || target.is_some_and(|o| !o.target_refs.contains(&s.speaker_ref_id));
    let next = s
        .choices
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            if c.is_continue_followup {
                return Some((i, 100));
            }
            if c.is_goodbye {
                return Some((
                    i,
                    if combat_target {
                        90
                    } else if leave {
                        4
                    } else {
                        0
                    },
                ));
            }
            if c.is_barter_shortcut || c.skill_check.is_some_and(|k| !k.passed) {
                return None;
            }
            let topic = dialogue.topics.get(&c.dial_id);
            if topic.is_some_and(|t| t.edid.to_ascii_lowercase().contains("debug")) {
                return None;
            }
            if s.visited_dials.contains(&c.dial_id) {
                return None;
            }
            let info = c.info_idx.and_then(|index| dialogue.infos.get(index))?;
            if !eligible(info) {
                return None;
            }
            let mut rank = score(info, view, plan, id)?;
            if combat_target {
                if info
                    .result_scripts
                    .iter()
                    .chain(&info.end_scripts)
                    .any(|script| {
                        scda_calls_function(
                            &script.bytecode,
                            openbryo_world::script::FN_START_COMBAT,
                        )
                    })
                {
                    rank = 80;
                } else if info.is_goodbye() {
                    rank = 70;
                } else if info.linked_topics.is_empty() {
                    rank = 60;
                }
            }
            // Some perk or skill checks lead directly into an NPC response
            // whose result advances the quest. Only rank the offered opener.
            if !plan.route.local() && !leave {
                for next in &info.follow_up_infos {
                    let Some(reply) = dialogue.infos.iter().find(|i| i.form_id == *next) else {
                        continue;
                    };
                    if eligible(reply) {
                        if let Some(value) = score(reply, view, plan, id) {
                            rank = rank.max(value.saturating_sub(1));
                        }
                    }
                }
            }
            // Menus can lead to a second topic before any quest result is attached.
            for linked in &info.linked_topics {
                for &index in dialogue.topic_infos.get(linked).into_iter().flatten() {
                    if !eligible(&dialogue.infos[index]) {
                        continue;
                    }
                    if let Some(value) = score(&dialogue.infos[index], view, plan, id) {
                        rank = rank.max(value.saturating_sub(2));
                    }
                }
            }
            // Some main-story topics are only learned in conversation
            // (INFO::NAME), or have an intermediate linked reply. Follow
            // these edges in the ESM, without acting on unoffered replies.
            if !plan.route.local() && rank < 8 && !leave {
                let mut seen = s.visited_dials.clone();
                let mut frontier = vec![info];
                for depth in 1..=4 {
                    let mut next = Vec::new();
                    for src in frontier {
                        for &dial in src.linked_topics.iter().chain(&src.add_topics) {
                            if !seen.insert(dial) {
                                continue;
                            }
                            for &index in dialogue.topic_infos.get(&dial).into_iter().flatten() {
                                let linked = &dialogue.infos[index];
                                if !eligible(linked)
                                    || (linked.is_say_once()
                                        && view.rpg.said_infos.contains(&linked.form_id))
                                {
                                    continue;
                                }
                                if let Some(value) = score(linked, view, plan, id) {
                                    rank = rank.max(value.saturating_sub(depth));
                                    next.push(linked);
                                }
                            }
                        }
                    }
                    if next.is_empty() || rank >= 8 {
                        break;
                    }
                    frontier = next;
                }
            }
            if c.skill_check.is_some() && rank >= 8 {
                rank += 1;
            } else if !plan.route.local()
                && c.skill_check.is_some_and(|k| k.passed)
                && !info.follow_up_infos.is_empty()
            {
                rank = rank.max(5);
            }
            Some((i, rank))
        })
        .max_by_key(|&(i, rank)| (rank, std::cmp::Reverse(i)))
        .map(|(i, _)| i)
        .ok_or_else(|| {
            format!(
                "No eligible dialogue choice for {} in {} INFO={:?}, offered={:?}",
                s.speaker_edid,
                view.esm.quests[&id].edid,
                s.current_info_id,
                s.choices.iter().map(|c| c.info_form_id).collect::<Vec<_>>()
            )
        })?;
    if next == s.selected {
        println!(
            "[route] speaker={} INFO={:?} choice={next} topics={:?}",
            s.speaker_edid,
            s.choices[next].info_form_id,
            s.choices
                .iter()
                .map(|c| dialogue
                    .topics
                    .get(&c.dial_id)
                    .map_or("exit", |t| t.edid.as_str()))
                .collect::<Vec<_>>()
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
        "VMQ01" => &[60, 50, 45, 40, 36, 34, 30, 20],
        "VMQTops" => &[43, 40, 60, 65, 20, 10, 5],
        "VHDLegionBattle" => &[41, 40, 30, 20, 10],
        "vHDBattleController" => &[45, 10],
        "VMQYesMan03" => &[100, 90, 80, 77],
        _ => &[],
    };
    for index in order {
        if let Some(o) = q
            .objectives
            .iter()
            .filter(visible)
            .find(|o| o.index == *index)
        {
            if q.edid == "VMQ01" && o.index == 40 {
                // Town markers lead to Novac. Follow the witness's actual
                // cell after arrival, even when he walks indoors mid-approach.
                if let Some(witness) = q.objectives.iter().find(|o| o.index == 45) {
                    let arrived = v
                        .esm
                        .find_map_marker_by_edid_or_name("NovacMapMarker")
                        .is_some_and(|m| v.rpg.discovered_map_markers.contains(&m.form_id));
                    if arrived
                        || v.world.is_some_and(|w| {
                            w.runtimes.iter().any(|rt| {
                                witness.target_refs.contains(&rt.form_id) && rt.is_alive_active()
                            })
                        })
                    {
                        return Some(witness);
                    }
                }
            }
            return Some(o);
        }
    }
    if let Some(o) = q.objectives.iter().filter(visible).max_by_key(|o| o.index) {
        return Some(o);
    }
    let index = match q.edid.as_str() {
        "VMS16" if v.stage("VMS16") == 0 => {
            return v
                .esm
                .find_quest_by_edid("VMQ01")?
                .objectives
                .iter()
                .find(|o| o.index == 20)
        }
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

pub(super) fn target(v: &View<'_>, id: u32, attack: bool, loot: bool) -> Option<(Goal, f32)> {
    let w = v.world?;
    let scene = &w.scene;
    let foot = w.player.foot_pos;
    if !v.rpg.is_ref_enabled(v.esm, id)
        || (!loot && v.rpg.dead_actors.contains(&id))
        || v.rpg.picked_up_refs.contains(&id)
    {
        return None;
    }
    if let Some((i, rt)) = w.runtimes.iter().enumerate().find(|(_, rt)| {
        rt.form_id == id && (rt.is_alive_active() || (loot && rt.state == ActorAiState::Dead))
    }) {
        let goal = if rt.is_alive_active() && (attack || rt.hostile) {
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
    if let Some((i, d)) = scene
        .swing_doors
        .iter()
        .enumerate()
        .find(|(_, d)| d.refr_form_id == id)
    {
        return Some((Goal::SwingDoor(i), dist(foot, d.pos)));
    }
    if let Some((i, t)) = scene
        .terminals
        .iter()
        .enumerate()
        .find(|(_, t)| t.form_id == id)
    {
        return Some((Goal::Terminal(i), dist(foot, t.pos)));
    }
    if let Some((i, a)) = scene
        .world_items
        .iter()
        .enumerate()
        .find(|(_, a)| a.form_id == id)
    {
        return Some((Goal::WorldItem(i), dist(foot, a.pos)));
    }
    if let Some((i, c)) = scene
        .containers
        .iter()
        .enumerate()
        .find(|(_, c)| c.form_id == id)
    {
        return Some((Goal::Container(i), dist(foot, c.pos)));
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
    let here = if scene.is_interior {
        PortalNode::from_scene(scene, v.esm)?
    } else {
        PortalNode::Worldspace(v.esm.find_world(&w.world_edid)?.form_id)
    };
    let (there, pos) = if let Some(a) = v.rpg.world_actors.get(id) {
        if a.is_dead && !loot {
            return None;
        }
        (
            PortalNode::from_cell_id(v.esm, a.cell_id)?,
            Vec3::from_array(a.pos),
        )
    } else if let Some(marker) = v.esm.find_map_marker_by_id(id) {
        (
            PortalNode::Worldspace(marker.world_id),
            Vec3::from_array(marker.pos),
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
    // A parallel XTEL can be closer and usable while the BFS door is locked
    // or disabled. Only consider doors leading to the *same* next graph node.
    if let Some((index, door)) = scene
        .doors
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            v.esm
                .door_owners
                .get(&d.dest_door_ref_id)
                .and_then(|&owner| PortalNode::from_owner(v.esm, owner))
                == Some(hop.to_node)
                && v.rpg.is_ref_enabled(v.esm, d.form_id)
                && v.rpg
                    .effective_lock(d.form_id, d.lock)
                    .is_none_or(|l| l.key_form_id.is_some_and(|key| v.rpg.item_count(key) > 0))
        })
        .min_by(|(_, a), (_, b)| dist(foot, a.pos).total_cmp(&dist(foot, b.pos)))
    {
        return Some((Goal::Door(index), dist(foot, door.pos)));
    }
    if scene.doors.iter().any(|d| d.form_id == hop.door_ref_id) {
        return None;
    }
    Some((Goal::Reach(hop.door_pos), dist(foot, hop.door_pos)))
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
            if let Some(world) = v.world.filter(|w| !w.scene.is_interior) {
                self.first_exit.get_or_insert(world.player.foot_pos);
            }
            // After all three wells, the authored alternative to starting the
            // campfire tutorial sends the player back to Trudy. Her greeting
            // completes the same VCG02 quest and opens the actual town scene.
            if plan.route.local() {
                if let Some(q) = v.esm.find_quest_by_edid("VCG02") {
                    if v.rpg.completed_objectives.contains(&(q.form_id, 60))
                        && !v.quest_done("VCG02")
                    {
                        if let AppOverlay::Dialogue(s) = v.overlay {
                            if !s.has_more_pages() {
                                if let Some(i) = s.choices.iter().position(|c| {
                                    v.esm
                                        .dialogue()
                                        .topics
                                        .get(&c.dial_id)
                                        .is_some_and(|t| t.edid == "VCG02GSSunnySmilesTopic007")
                                }) {
                                    return Ok(Some(row(s.selected, i, CONTROLLER_BUTTON_A)));
                                }
                            }
                        }
                        if active(v, q.form_id, 70) && matches!(v.overlay, AppOverlay::None) {
                            return self.world_input(v, q, dt);
                        }
                    }
                }
            }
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
            AppOverlay::Dialogue(s)
                if !self.bought_supplies
                    && v.esm.quests[&id].edid == "VMQ01"
                    && (active(v, id, 34) || active(v, id, 30))
                    && !s.has_more_pages() =>
            {
                if let Some(i) = s.choices.iter().position(|c| {
                    c.is_barter_shortcut
                        || c.info_idx
                            .and_then(|index| v.esm.dialogue().infos.get(index))
                            .is_some_and(|info| {
                                info.result_scripts
                                    .iter()
                                    .chain(&info.end_scripts)
                                    .any(|rs| {
                                        scda_calls_function(&rs.bytecode, FN_SHOW_BARTER_MENU)
                                    })
                            })
                }) {
                    return Ok(Some(row(s.selected, i, CONTROLLER_BUTTON_A)));
                }
                return conversation(v, plan, id, s).map(Some);
            }
            AppOverlay::Barter { session, .. } => {
                let stock = session.merchant_stock(v.rpg);
                let best = stock
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| {
                        let food = v.esm.alchs.get(&item.form_id)?;
                        let price = session.buy_price(v.esm, v.rpg, item.form_id);
                        (food.heal_hp > 0. && item.count > 0 && price <= v.rpg.caps)
                            .then_some((i, food.heal_hp / price.max(1) as f32))
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((i, _)) = best {
                    if session.merchant_selected == i {
                        println!(
                            "[route] buy aid {:08X} caps={}",
                            stock[i].form_id, v.rpg.caps
                        );
                    }
                    return Ok(Some(row(session.merchant_selected, i, CONTROLLER_BUTTON_A)));
                }
                self.bought_supplies = true;
                println!(
                    "[route] supplies caps={} stimpaks={}",
                    v.rpg.caps,
                    v.rpg
                        .inventory
                        .iter()
                        .filter(|item| openbryo_world::rpg::is_engine_stimpak(v.esm, item.form_id))
                        .map(|i| i.count)
                        .sum::<u32>()
                );
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
            }
            AppOverlay::Dialogue(s) => return conversation(v, plan, id, s).map(Some),
            AppOverlay::PipBoy(pb) if self.heal_item.is_some() => {
                if pb.tab != crate::PipBoyTab::Items {
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_RIGHTSHOULDER)));
                }
                let items = crate::filtered_inventory_ids(v.esm, v.rpg, pb.item_cat_idx);
                let index = items
                    .iter()
                    .position(|id| Some(*id) == self.heal_item)
                    .ok_or("Healing item disappeared from the Pip-Boy")?;
                if pb.item_selected == index {
                    self.heal_item = None;
                    self.last_meal = 8.0;
                }
                return Ok(Some(row(pb.item_selected, index, CONTROLLER_BUTTON_A)));
            }
            AppOverlay::PipBoy(pb) if !plan.route.local() && v.rpg.has_pending_level_up() => {
                let button = if pb.tab == crate::PipBoyTab::Stats {
                    CONTROLLER_BUTTON_A
                } else {
                    CONTROLLER_BUTTON_LEFTSHOULDER
                };
                return Ok(Some(InputFrame::press(button)));
            }
            AppOverlay::LevelUp(lu)
                if !plan.route.local() && lu.step == 0 && lu.points_remaining > 0 =>
            {
                // The captive witness has an authored Speech 40 option.
                // Use earned points, then leave the rest to the ordinary build.
                let i = Skill::Speech.index();
                if lu.base_skills[i].saturating_add(lu.added_skills[i]) < 40 {
                    return Ok(Some(row(
                        lu.skill_selected,
                        i,
                        CONTROLLER_BUTTON_DPAD_RIGHT,
                    )));
                }
                return Ok(None);
            }
            AppOverlay::LevelUp(lu) if !plan.route.local() && lu.step == 1 => {
                // Manny has a perk-gated reply about the Khans. Choose it at
                // level two if offered, then use later perks for protection.
                let next = ["ConfirmedBachelor", "Toughness"]
                    .into_iter()
                    .find_map(|edid| {
                        lu.esm_perks.iter().position(|row| {
                            v.esm
                                .perks
                                .get(&row.form_id)
                                .is_some_and(|p| p.edid.eq_ignore_ascii_case(edid))
                        })
                    })
                    .unwrap_or(0);
                if next == lu.perk_selected {
                    if let Some(p) = lu
                        .esm_perks
                        .get(next)
                        .and_then(|row| v.esm.perks.get(&row.form_id))
                    {
                        println!("[route] choosing offered perk {}", p.edid);
                    }
                }
                return Ok(Some(row(lu.perk_selected, next, CONTROLLER_BUTTON_A)));
            }
            AppOverlay::Vats { session, .. } => {
                if session.executing {
                    return Ok(Some(InputFrame::default()));
                }
                let Some((_, _, rid)) = self.goal else {
                    return Err("Unsolicited targeting menu".into());
                };
                let selected = session.targets.iter().position(|&index| {
                    w.runtimes
                        .get(index)
                        .is_some_and(|rt| rt.form_id == rid && rt.hostile && rt.is_alive_active())
                });
                let button = if let Some(target) = selected {
                    if target != session.selected_target {
                        CONTROLLER_BUTTON_DPAD_RIGHT
                    } else if !session.queued.is_empty()
                        && (session.remaining_ap(v.rpg) < session.ap_cost_per_shot
                            || session.queued.len() >= 3
                            || session.projected_damage_on_target(session.current_actor_idx())
                                >= w.runtimes[session.current_actor_idx()].hp)
                    {
                        CONTROLLER_BUTTON_X
                    } else {
                        let parts = session.part_stats_with_esm(
                            Some(v.esm),
                            w.player.eye_pos(),
                            &w.scene,
                            &w.runtimes,
                            v.rpg,
                        );
                        let (part, stat) = parts
                            .iter()
                            .enumerate()
                            .max_by_key(|(_, p)| (p.hit_chance as f32 * p.projected_damage) as i32)
                            .unwrap();
                        if stat.hit_chance == 0
                            || session.remaining_ap(v.rpg) < session.ap_cost_per_shot
                        {
                            CONTROLLER_BUTTON_B
                        } else {
                            return Ok(Some(row(session.selected_part, part, CONTROLLER_BUTTON_A)));
                        }
                    }
                } else {
                    CONTROLLER_BUTTON_B
                };
                return Ok(Some(InputFrame::press(button)));
            }
            AppOverlay::Loot(loot) => {
                let (rid, items) = match loot.source {
                    LootSource::Actor(i) => {
                        let id = w.scene.actors[i].form_id;
                        (id, v.rpg.actor_loot.get(&id))
                    }
                    LootSource::Container(i) => {
                        let id = w.scene.containers[i].form_id;
                        (id, v.rpg.container_contents.get(&id))
                    }
                };
                let take = self.goal.is_some_and(|(_, _, target)| target == rid)
                    && loot.active_pane == 0
                    && items.is_some_and(|list| !list.is_empty());
                return Ok(Some(InputFrame::press(if take {
                    CONTROLLER_BUTTON_X
                } else {
                    CONTROLLER_BUTTON_B
                })));
            }
            AppOverlay::Terminal(term) if term.unlocked => {
                let page = v
                    .esm
                    .terminals
                    .get(&term.menu_id)
                    .ok_or_else(|| format!("Unknown page at {}", term.terminal_name))?;
                let entry = term.entry_indices.iter().position(|&index| {
                    page.items
                        .get(index)
                        .is_some_and(|m| !m.result_script.is_empty() || m.sub_menu_id.is_some())
                });
                let Some(entry) = entry else {
                    return Err(format!("No actionable entry at {}", term.terminal_name));
                };
                let key = (
                    term.terminal_ref_id,
                    term.menu_id,
                    term.entry_indices[entry],
                );
                if self.last_terminal == Some(key) {
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
                }
                if term.selected_entry == entry {
                    self.last_terminal = Some(key);
                }
                return Ok(Some(row(term.selected_entry, entry, CONTROLLER_BUTTON_A)));
            }
            AppOverlay::Terminal(term) => {
                return Err(format!(
                    "Quest terminal {} requires access, Science {}/{}",
                    term.terminal_name, term.player_science, term.required_science
                ))
            }
            AppOverlay::None => {}
            _ => return Ok(None),
        }
        self.world_input(v, &v.esm.quests[&id], dt)
    }

    fn world_input(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        dt: f32,
    ) -> Result<Option<InputFrame>, String> {
        let Some(w) = v.world else {
            return Ok(None);
        };
        let id = q.form_id;
        self.delay -= dt;
        if self.delay > 0.0 || v.dialogue_camera || w.director.player_controls.movement_disabled {
            return Ok(Some(InputFrame::default()));
        }
        // Approach hostile rooms from stealth. Return to a standing posture
        // for the deputy's dialogue once immediate threats are gone.
        let eye = w.player.eye_pos();
        let visible = |a: &openbryo_world::rpg::ActorRuntime| {
            let aabb = a.world_aabb;
            let mut aim = aabb.center();
            aim.z += (aabb.max.z - aabb.min.z) * 0.12;
            let ray = aim.sub(eye);
            let direction = ray.normalize_or_z();
            let reach = aabb
                .intersects_ray(eye, direction, ray.length())
                .unwrap_or(ray.length());
            w.scene
                .collider
                .raycast_distance(eye, direction, reach)
                .is_none()
        };
        // Record the actual inbound walk so the return route doesn't assume
        // that a parallel maintenance door is unlocked.
        if q.edid == "VMQ01" && active(v, id, 34) && w.scene.is_interior {
            if self.rescue_cell != w.scene.cell_form_id {
                self.rescue_cell = w.scene.cell_form_id;
                self.rescue_walk.clear();
            }
            let foot = w.player.foot_pos;
            if self.rescue_walk.last().is_none_or(|&p| dist(foot, p) > 24.) {
                if let Some(i) = self
                    .rescue_walk
                    .iter()
                    .rposition(|&p| dist(foot, p) < 22. && (p.z - foot.z).abs() < 32.)
                {
                    self.rescue_walk.truncate(i + 1);
                } else {
                    self.rescue_walk.push(foot);
                }
            }
        }
        let return_walk = q.edid == "VMQ01"
            && active(v, id, 40)
            && w.scene.is_interior
            && self.rescue_cell == w.scene.cell_form_id;
        let sneak = q.edid == "VMQ01"
            && active(v, id, 34)
            && w.scene.is_interior
            && w.runtimes.iter().any(|a| {
                a.hostile
                    && a.is_alive_active()
                    && dist(a.pos, w.player.foot_pos) < 1500.0
                    && (visible(a)
                        || !w.runtimes.iter().any(|rt| {
                            rt.is_alive_active()
                                && !rt.hostile
                                && dist(rt.pos, w.player.foot_pos) < crate::ACTOR_INTERACT_REACH
                        }))
            });
        // A crouched interaction with a friendly NPC opens their pockets.
        // Leave the tutorial's sneak stance before approaching townspeople.
        if w.player.crouching != sneak && !w.director.player_controls.sneaking_disabled {
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_LEFTSTICK)));
        }
        self.vats_wait -= dt;
        let obj = objective(v, q);
        let travelling =
            q.edid == "VMQ01" && !w.scene.is_interior && obj.is_some_and(|o| o.index == 40);
        self.last_meal -= dt;
        if travelling
            && v.rpg.hp < v.rpg.max_hp * 0.75
            && self.last_meal <= 0.
            && !w.director.player_controls.pipboy_disabled
        {
            if let Some(item) = v
                .rpg
                .inventory
                .iter()
                .find(|i| v.esm.alchs.get(&i.form_id).is_some_and(|a| a.heal_hp > 0.0))
            {
                self.heal_item = Some(item.form_id);
                println!("[route] use aid {:08X} hp={}", item.form_id, v.rpg.hp);
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
            }
        }
        let threat = w
            .runtimes
            .iter()
            .filter(|a| {
                a.hostile
                    && a.is_alive_active()
                    && (!travelling
                        || (self.highway_leg >= 3
                            && visible(a)
                            && dist(a.pos, w.player.foot_pos) < 850.0))
                    && dist(a.pos, w.player.foot_pos) < if sneak { 1500. } else { 1000. }
                    && (!(sneak || return_walk) || visible(a))
            })
            .min_by(|a, b| {
                dist(a.pos, w.player.foot_pos).total_cmp(&dist(b.pos, w.player.foot_pos))
            })
            .map(|rt| (rt.form_id, Goal::Shoot(rt.world_aabb.center())));
        if q.edid == "VMQ01"
            && w.scene.is_interior
            && threat.is_none()
            && v.rpg.has_pending_level_up()
            && !w.director.player_controls.pipboy_disabled
        {
            if self.level_menu_attempts > 6 {
                return Err("Could not assign earned skill points via Pip-Boy".into());
            }
            self.level_menu_attempts += 1;
            println!(
                "[route] Pip-Boy level {} points={}",
                v.rpg.level, v.rpg.pending_skill_points
            );
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
        }
        // Approach the first checkpoint on the road side of Primm's walls.
        // These are named landmarks in the player's data, used only for walking.
        let road =
            if q.edid == "VMQ01" && obj.is_some_and(|o| o.index == 30) && !w.scene.is_interior {
                let legs = self.primm_approach.get_or_insert_with(|| {
                    let mut legs = Vec::new();
                    for edid in ["PrimmNCRTrooper1REF", "PrimmNCRDeputyRef1"] {
                        if let Some(guard) = v
                            .esm
                            .persistent_actors
                            .values()
                            .find(|a| a.edid.eq_ignore_ascii_case(edid))
                        {
                            legs.push((guard.ref_id, Vec3::from_array(guard.home_pos)));
                        }
                    }
                    if let Some(marker) = v.esm.find_map_marker_by_edid_or_name("PrimmMapMarker") {
                        legs.push((marker.form_id, Vec3::from_array(marker.pos)));
                    }
                    legs
                });
                while legs
                    .get(self.primm_leg)
                    .is_some_and(|&(_, p)| dist(w.player.foot_pos, p) < 390.)
                {
                    self.primm_leg += 1;
                }
                legs.get(self.primm_leg)
                    .map(|&(rid, p)| (rid, Goal::Reach(p)))
            } else {
                None
            };
        // After a second visit to the clinic, take the same walk out to the
        // main road that worked on leaving the clinic during the tutorial.
        // Only steer toward that route until clear of the entrance steps.
        if q.edid == "VMS16"
            && active(v, id, 50)
            && v.rpg.completed_objectives.contains(&(id, 45))
            && !self.left_exit
            && !w.scene.is_interior
        {
            if let Some(origin) = self.first_exit {
                let d = dist(origin, w.player.foot_pos);
                if d < 160.0 {
                    self.returning_to_town = true;
                }
                if d > 650.0 && self.returning_to_town {
                    self.returning_to_town = false;
                    self.left_exit = true;
                }
            }
        }
        // Follow the patrol station and highway rest stop before turning
        // east. The landmarks lack EDIDs. Use the authored XMRK refs so the
        // same walk works with localized marker names and map text.
        let highway =
            if q.edid == "VMQ01" && !w.scene.is_interior && obj.is_some_and(|o| o.index == 40) {
                const STOPS: [u32; 3] = [0x0015_3403, 0x0015_1fed, 0x0015_3942];
                let mut next = None;
                while let Some(&reference) = STOPS.get(self.highway_leg) {
                    let marker = v
                        .esm
                        .find_map_marker_by_id(reference)
                        .ok_or_else(|| format!("Missing highway map marker {reference:08X}"))?;
                    // Stay between the patrol station and the dry lake,
                    // then follow the road past the rest stop from the east.
                    let mut position = Vec3::from_array(marker.pos);
                    let west = v
                        .esm
                        .find_map_marker_by_id(STOPS[0])
                        .ok_or("Missing highway origin")?;
                    let east = v
                        .esm
                        .find_map_marker_by_id(0x0014_5d50)
                        .ok_or("Missing dry lake")?;
                    if self.highway_leg < 2 {
                        position.x = west.pos[0] + 0.29 * (east.pos[0] - west.pos[0]);
                    }
                    if dist(w.player.foot_pos, position) < 1200.0 {
                        self.highway_leg += 1;
                    } else {
                        next = Some((reference, Goal::Reach(position)));
                        break;
                    }
                }
                next
            } else {
                None
            };
        // Once the scripted Nipton exit trigger switches the active waypoint
        // to Novac, head east toward Wolfhorn Ranch and around the mountains.
        let east = if travelling
            && self.highway_leg >= 3
            && v.rpg.discovered_map_markers.contains(&0x000c_df13)
            && !v.rpg.is_ref_enabled(v.esm, 0x0017_7d36)
        {
            let mut next = None;
            for &rid in [0x0010_c6c8, 0x0010_c6c9, 0x0015_492c]
                .iter()
                .skip(self.novac_leg)
            {
                let point = Vec3::from_array(
                    v.esm
                        .find_map_marker_by_id(rid)
                        .ok_or("Missing marker on route to Novac")?
                        .pos,
                );
                if dist(w.player.foot_pos, point) < 1450. {
                    self.novac_leg += 1;
                } else {
                    next = Some((rid, Goal::Reach(point)));
                    break;
                }
            }
            next
        } else {
            None
        };
        let town_road = if self.returning_to_town {
            v.esm
                .find_quest_by_edid("VCG02")
                .and_then(|q| q.objectives.iter().find(|o| o.index == 70))
                .and_then(|o| o.target_refs.first())
                .and_then(|&rid| target(v, rid, false, false).map(|(goal, _)| (rid, goal)))
        } else {
            None
        };
        // Follow the open side of the motel instead of walking into its fence.
        let mut motel = None;
        if q.edid == "VMQ01" && !w.scene.is_interior && obj.is_some_and(|o| o.index == 45) {
            while let Some(&rid) = MOTEL.get(self.motel_leg) {
                let pos = Vec3::from_array(
                    *v.esm
                        .persistent_positions
                        .get(&rid)
                        .ok_or("Missing Novac motel waypoint")?,
                );
                if dist(w.player.foot_pos, pos) < 250.0 {
                    self.motel_leg += 1;
                } else {
                    motel = Some((rid, Goal::Reach(pos)));
                    break;
                }
            }
        }
        if q.edid == "VMQ01" && w.scene.is_interior && obj.is_some_and(|o| o.index == 45) {
            self.witness_room = w.scene.cell_form_id;
        }
        if q.edid == "VMQ01"
            && w.scene.is_interior
            && self.witness_room == w.scene.cell_form_id
            && obj.is_some_and(|o| o.index == 50)
        {
            // Both Boulder City QSTAs test GetInWorldspace. Step back out of
            // the motel using the entrance we can reach from this interior.
            if let Some(marker) = v.esm.find_map_marker_by_edid_or_name("NovacMapMarker") {
                if let Some((door @ Goal::Door(_), _)) = target(v, marker.form_id, false, false) {
                    motel = Some((marker.form_id, door));
                }
            }
        }
        let candidate = threat
            .or(motel)
            .or(town_road)
            .or(road)
            .or(highway)
            .or(east)
            .or_else(|| {
                let o = obj?;
                let attack = matches!(
                    (q.edid.as_str(), o.index),
                    ("VMS16b", 10 | 70) | ("VMS16", 70)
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
                        let loot = matches!(
                            (q.edid.as_str(), o.index),
                            ("VMQ01", 36 | 46) | ("VMQTops", 43) | ("VMQYesMan01", 10 | 15)
                        );
                        target(v, rid, attack, loot).map(|(g, d)| (rid, g, d))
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
        let key = (id, obj.map_or(-1, |o| o.index), rid);
        if matches!(goal, Goal::Reach(pos) if dist(w.player.foot_pos, pos) < 25.0) {
            self.waiting += dt;
            if self.waiting > 30.0 {
                return Err(format!("Reached {} QOBJ={} marker {rid:08X} without an interaction or quest transition", q.edid,key.1));
            }
        } else {
            self.waiting = 0.;
        }
        if self.goal != Some(key) {
            println!("[route] {} QOBJ={} QSTA={rid:08X} {goal:?}", q.edid, key.1);
            self.goal = Some(key);
            self.waiting = 0.;
            self.last_terminal = None;
            self.attempts = 0;
        }
        self.nav.enable_detours();
        if return_walk && matches!(goal, Goal::Door(_)) && !self.rescue_walk.is_empty() {
            println!(
                "[route] retrace {} observed points to exit",
                self.rescue_walk.len()
            );
            self.nav.retrace(std::mem::take(&mut self.rescue_walk));
        }
        let mut pad = self.nav.approach(v, goal, dt)?;
        if matches!(goal, Goal::Shoot(_)) {
            if q.edid == "VMQ01"
                && self.primm_leg > 0
                && self.vats_wait <= 0.0
                && v.rpg.ap >= openbryo_world::gameplay::weapon_vats_ap_cost(v.esm, v.rpg)
                && !v.rpg.weapon_holstered
                && pad.lt > 0.35
                && w.runtimes.iter().zip(&w.scene.actors).any(|(a, actor)| {
                    a.form_id == rid
                        && !actor.is_creature
                        && a.hostile
                        && dist(a.pos, w.player.foot_pos) < 980.0
                })
            {
                self.vats_wait = 3.0;
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_RIGHTSHOULDER)));
            }
            pad = self.combat.engage(v, pad, dt)?;
        }
        if travelling
            && pad.ly < -0.65
            && w.player.grounded
            && pad.buttons == 0
            && w.runtimes
                .iter()
                .any(|a| a.hostile && a.is_alive_active() && dist(a.pos, w.player.foot_pos) < 1550.)
        {
            pad.buttons |= 1 << CONTROLLER_BUTTON_LEFTSHOULDER;
        }
        if pad.held(CONTROLLER_BUTTON_A) {
            self.delay = 0.65;
            // Door travel may leave the same QSTA selected. Bound repeated
            // interactions with the actual target, excluding intermediate hops.
            if !matches!(goal, Goal::Door(_)) {
                self.attempts += 1;
                if self.attempts > 4 {
                    return Err(format!(
                        "No progress at {} QOBJ={} QSTA={rid:08X} {goal:?}",
                        q.edid, key.1
                    ));
                }
            }
        }
        Ok(Some(pad))
    }
}

#[cfg(test)]
pub(super) fn check_route_metadata(esm: &crate::EsmIndex) {
    use openbryo_world::portal::CellPortalGraph;
    use std::collections::BTreeSet;

    // Verify that the policy can recognize real result records, including
    // cross-quest freeform dialogue and reference-prefixed statements.
    let qid = esm.find_quest_by_edid("VMS16").unwrap().form_id;
    let mut recruits = BTreeSet::new();
    let mut stages = BTreeSet::new();
    for info in &esm.dialogue().infos {
        if esm
            .dialogue()
            .topics
            .get(&info.dial_id)
            .is_some_and(|t| t.edid.to_ascii_lowercase().contains("debug"))
        {
            continue;
        }
        for result in info.result_scripts.iter().chain(&info.end_scripts) {
            effects(result, |op, id, number| {
                if let Some(n) = number.filter(|_| id == qid) {
                    match op {
                        FN_SET_OBJECTIVE_COMPLETED => {
                            recruits.insert(n);
                        }
                        FN_SET_STAGE => {
                            stages.insert(n);
                        }
                        _ => {}
                    }
                }
            });
        }
    }
    for index in [20, 30, 40, 45] {
        assert!(recruits.contains(&index), "No recruit INFO for {index}");
    }
    for stage in [5, 10, 50, 60, 65, 70] {
        assert!(stages.contains(&stage), "No stage INFO for {stage}");
    }

    // The Novac perk gates an opener, while the follow-up contains the
    // result. This verifies the plan against the actual records, without
    // granting the perk or selecting anything in a live dialogue session.
    for rid in MOTEL {
        assert!(
            esm.persistent_positions.contains_key(&rid),
            "Missing Novac approach marker {rid:08X}"
        );
    }
    let perk = esm.find_perk_by_edid("ConfirmedBachelor").unwrap();
    assert!(perk.is_playable && !perk.is_hidden && perk.min_level == 2);
    let main = esm.find_quest_by_edid("VMQ01").unwrap();
    let dialogue = esm.dialogue();
    assert!(
        dialogue.infos.iter().any(|opener| {
            opener.conditions.iter().any(|c| {
                c.func_id == openbryo_formats::esm::CTDA_HAS_PERK
                    && c.param1 == perk.form_id
                    && c.run_on == 1
            }) && opener.follow_up_infos.iter().any(|next| {
                let Some(reply) = dialogue.infos.iter().find(|i| i.form_id == *next) else {
                    return false;
                };
                let mut found = false;
                for result in reply.result_scripts.iter().chain(&reply.end_scripts) {
                    effects(result, |op, id, number| {
                        found |= op == FN_SET_STAGE && id == main.form_id && number == Some(50);
                    });
                }
                found
            })
        }),
        "Missing Novac perk-gated follow-up to Boulder City"
    );

    // Static reachability only. Walking those hops, locks and all, is checked
    // separately in the continuous integration tests.
    let graph = CellPortalGraph::from_esm(esm);
    let mut from = PortalNode::Worldspace(esm.default_world().unwrap().form_id);
    for (name, indices) in [
        ("VMS16", &[5, 10, 20, 30, 40, 45, 50, 65][..]),
        ("VMS16b", &[20, 10, 15][..]),
        ("VMQ01", &[30, 34, 45, 60][..]),
        ("VMQTops", &[10][..]),
    ] {
        let q = esm.find_quest_by_edid(name).unwrap();
        for &index in indices {
            let o = q.objectives.iter().find(|o| o.index == index).unwrap();
            let to = o
                .target_refs
                .iter()
                .find_map(|id| {
                    esm.persistent_actors
                        .get(id)
                        .and_then(|a| PortalNode::from_owner(esm, a.home_owner))
                })
                .unwrap_or_else(|| panic!("Missing {name} actor QSTA {index}"));
            let path = graph
                .find_portal_path_nodes(from, to, None, None)
                .unwrap_or_else(|| {
                    panic!("No XTEL path for {name} QOBJ {index} from {from:?} to {to:?}")
                });
            assert!(path
                .iter()
                .all(|hop| hop.door_ref_id != 0 && hop.dest_door_ref_id != 0));
            from = to;
        }
    }
}
