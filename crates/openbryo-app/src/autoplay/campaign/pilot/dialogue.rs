//! Rank only eligible, offered responses using their authored result scripts.
use super::{active, objective, row, InputFrame, Plan, Route, View};
use crate::DialogueSession;
use openbryo_formats::esm::{CompiledScript, DialogueInfo, QUEST_STAGE_FAIL};
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;
use openbryo_world::script::{
    scda_calls_function, FN_COMPLETE_QUEST, FN_FAIL_QUEST, FN_SET_OBJECTIVE_COMPLETED,
    FN_SET_OBJECTIVE_DISPLAYED, FN_SET_STAGE, FN_SHOW_BARTER_MENU, FN_SHOW_REPAIR_MENU,
    FN_START_QUEST,
};

/// Read only constant quest arguments from statement-level INFO result metadata.
/// `OP_REF` carries a reference index in place of a length. Never search raw
/// byte windows for opcodes, since a number inside an unrelated payload can match.
pub(super) fn effects(script: &CompiledScript, mut visit: impl FnMut(u16, u32, Option<i32>)) {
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

fn finishes_tops(script: &CompiledScript, quest: u32) -> bool {
    let mut finish = false;
    effects(script, |op, id, number| {
        finish |= op == FN_SET_STAGE && id == quest && number == Some(80);
    });
    finish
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
                        Some(i32::from(s.index)) == number && s.has_flag(QUEST_STAGE_FAIL)
                    }));
            let on_path = plan.quests.contains(&id);
            if q.edid == "VMQTops"
                && op == FN_SET_STAGE
                && number == Some(80)
                && view.rpg.completed_stages.contains(&(id, 80))
            {
                reject = true;
            }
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

#[cfg(test)]
pub(super) fn check_persuasion(esm: &crate::EsmIndex) {
    let db = esm.dialogue();
    let id = |edid: &str| db.topics.values().find(|t| t.edid == edid).unwrap().form_id;
    for (source, answer, learned) in [
        (0x1164ee, "VMQTopsVMQTopsYesManTopic000", false),
        (0x1164f0, "YesManChip", true),
        (0x1164ec, "YesManBenny", true),
        (0x1164e6, "VMQTopsVMQTopsYesManTopic008", true),
        (0x157c46, "VMQTopsVMQTopsYesManTopic009", true),
    ] {
        let reply = db.infos.iter().find(|i| i.form_id == source).unwrap();
        let links = if learned {
            &reply.add_topics
        } else {
            &reply.linked_topics
        };
        assert!(links.contains(&id(answer)), "missing topic {answer}");
    }
    let swank = esm.persistent_actors[&super::travel::SWANK].base_id;
    let speech = |topic, threshold| {
        db.topic_infos[&topic]
            .iter()
            .map(|&i| &db.infos[i])
            .find(|i| {
                i.conditions.iter().any(|c| {
                    c.func_id == openbryo_formats::esm::CTDA_GET_ACTOR_VALUE
                        && c.param1 == crate::Skill::Speech.av_index()
                        && c.cmp_op() == 3
                        && c.comp_val == threshold
                })
            })
            .unwrap()
    };
    let start = id("SwankBennyBetrayalSpeech");
    let first = speech(id("VMQTopsVMQTopsSwankTopic015"), 15.);
    let second = speech(id("VMQTopsVMQTopsSwankTopic018"), 30.);
    assert!(db.topics[&start].is_top_level());
    assert!(db.topic_infos[&start]
        .iter()
        .any(|&i| db.infos[i].linked_topics.contains(&first.dial_id)));
    assert!(first.linked_topics.contains(&second.dial_id));
    for reply in [first, second] {
        assert_eq!(reply.speaker_id, Some(swank));
        assert!(reply
            .result_scripts
            .iter()
            .chain(&reply.end_scripts)
            .any(|script| {
                scda_calls_function(&script.bytecode, openbryo_world::script::FN_REWARD_XP)
            }));
    }
    let release = speech(id("VFreeformBoulderCityBCJessupTopic042"), 45.);
    let exchange = esm.find_quest_by_edid("VMS20").unwrap();
    for (name, dest) in [
        ("VFreeformBoulderCityBCJessupTopic022", release.dial_id),
        (
            "VFreeformBoulderCityBCLieutenantMonroeTopic015",
            id("VFreeformBoulderCityBCLieutenantMonroeTopic031"),
        ),
    ] {
        assert!(db.topic_infos[&id(name)]
            .iter()
            .any(|&i| db.infos[i].linked_topics.contains(&dest)));
    }
    let mut return_to_monroe = false;
    for script in release.result_scripts.iter().chain(&release.end_scripts) {
        effects(script, |op, quest, n| {
            return_to_monroe |=
                op == FN_SET_OBJECTIVE_DISPLAYED && quest == exchange.form_id && n == Some(70);
        });
    }
    assert!(return_to_monroe);
    let question = id("VDialogueBennyBennyTopic012");
    let challenge = speech(id("VDialogueBennyBennyTopic022"), 35.);
    assert!(db.infos.iter().any(|i| {
        i.conditions.iter().any(|c| {
            c.func_id == openbryo_formats::esm::CTDA_IS_ACTOR_TALKING_THROUGH_ACTIVATOR
                && c.comp_val == 1.
        }) && i.linked_topics.contains(&question)
    }));
    assert!(db.topic_infos[&question]
        .iter()
        .any(|&i| db.infos[i].linked_topics.contains(&challenge.dial_id)));
    let resolution = speech(id("VDialogueBennyBennyTopic024"), 50.);
    assert!(challenge.linked_topics.contains(&resolution.dial_id));
    let quest = esm.find_quest_by_edid("VMQTops").unwrap();
    for topic in ["TopsAllSeenBenny", "YesManBenny"] {
        assert!(db.topic_infos[&id(topic)].iter().any(|&i| {
            db.infos[i]
                .end_scripts
                .iter()
                .any(|s| finishes_tops(s, quest.form_id))
        }));
    }
    let mut search_suite = false;
    for result in resolution
        .result_scripts
        .iter()
        .chain(&resolution.end_scripts)
    {
        effects(result, |op, q, number| {
            search_suite |=
                op == FN_SET_OBJECTIVE_DISPLAYED && q == quest.form_id && number == Some(40);
        });
    }
    assert!(search_suite);
}

pub(super) fn conversation(
    view: &View<'_>,
    plan: &Plan,
    id: u32,
    s: &DialogueSession,
) -> Result<InputFrame, String> {
    if s.current_page + 1 < s.current_pages.len() || s.choices.is_empty() {
        return Ok(InputFrame::press(CONTROLLER_BUTTON_A));
    }
    let dialogue = view.esm.dialogue();
    // Caesar's follow-up adds the topic, but the assignment's End script
    // has to run before the new option appears in a fresh conversation.
    if id == 0x129d14
        && s.speaker_ref_id == 0x121ff0
        && s.current_info_id == Some(0x132f57)
        && view.rpg.completed_objectives.contains(&(id, 15))
        && !active(view, id, 20)
    {
        if let Some(exit) = s.choices.iter().position(|choice| choice.is_goodbye) {
            return Ok(row(s.selected, exit, CONTROLLER_BUTTON_A));
        }
    }
    // Both answers about Benny can finish the same repeatable stage. Give
    // the first answer's End script its turn by choosing the offered exit.
    if view.esm.quests[&id].edid == "VMQTops"
        && s.current_end_scripts
            .iter()
            .any(|script| finishes_tops(script, id))
    {
        if let Some(exit) = s.choices.iter().position(|choice| choice.is_goodbye) {
            if s.selected == exit {
                println!(
                    "[route] finish VMQTops conversation at {:?}",
                    s.current_info_id
                );
            }
            return Ok(row(s.selected, exit, CONTROLLER_BUTTON_A));
        }
    }
    // Check present and linked replies with the game's read-only context,
    // including any device carrying the current speaker's voice.
    let ctx = s.condition_context(view.esm, view.rpg);
    let eligible =
        |i: &DialogueInfo| i.allows_speaker(s.speaker_base_id) && i.conditions_pass(&ctx, view.esm);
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
            if c.is_barter_shortcut
                || c.skill_check.is_some_and(|k| !k.passed)
                || !view.available_topic(s, c.dial_id)
            {
                return None;
            }
            let topic = dialogue.topics.get(&c.dial_id);
            if topic.is_some_and(|t| t.edid.to_ascii_lowercase().contains("debug")) {
                return None;
            }
            if s.visited_dials.contains(&c.dial_id)
                && !((view.esm.quests[&id].edid == "VMQ05"
                    || super::lucky38::investigating(view, id))
                    && s.current_linked.contains(&c.dial_id)
                    && super::republic::counteroffer(
                        view,
                        s.speaker_ref_id,
                        s.current_info_id,
                        c.info_form_id,
                    ))
            {
                return None;
            }
            let info = c.info_idx.and_then(|index| dialogue.infos.get(index))?;
            if !eligible(info) {
                return None;
            }
            let mut rank = score(info, view, plan, id)?;
            if matches!(
                view.esm.quests[&id].edid.as_str(),
                "VMQHouse1"
                    | "VMQHouse2"
                    | "VMQHouse3"
                    | "VMQHouse4"
                    | "VMQHouse5"
                    | "VMQHouse6"
                    | "VMQHouse7"
                    | "VMQHouse8"
            ) {
                rank = rank.max(super::lucky38::priority(
                    view,
                    s.speaker_ref_id,
                    info.form_id,
                ));
            }
            rank = rank.max(super::fort::priority(
                view,
                &view.esm.quests[&id],
                s.speaker_ref_id,
                info.form_id,
            ));
            rank = rank.max(super::valley::priority(
                view,
                &view.esm.quests[&id],
                target.map_or(-1, |o| o.index),
                s.speaker_ref_id,
                info.form_id,
            ));
            rank = rank.max(super::weather::priority(
                view,
                &view.esm.quests[&id],
                s.speaker_ref_id,
                info.form_id,
            ));
            let edid = topic.map_or("", |t| t.edid.as_str());
            if s.speaker_ref_id == super::travel::FERRYMAN {
                // Both offers run the same crossing quest. Only the outward
                // trip belongs to the approach to the Fort.
                if info.form_id == 0x13a675
                    && super::travel::seeking_fort(view, &view.esm.quests[&id])
                {
                    return None;
                }
                if info.form_id == 0x133030 && super::travel::to_cove(view, &view.esm.quests[&id]) {
                    rank = rank.max(24);
                }
            }
            if s.speaker_ref_id == 0x139b6a && super::fort::meeting(view, &view.esm.quests[&id]) {
                match info.form_id {
                    // Accept the gate check and let the quest handle storage.
                    0x139b57 | 0x13a6f6 => rank = rank.max(24),
                    // Turning back here restarts the boat trip.
                    0x139b56 => return None,
                    _ => {}
                }
            }
            // Several answers complete the same group of Side Bets markers.
            // Report Pearl's pledge only if her own script granted it and the
            // present speaker actually offers the corresponding response.
            if plan.route == Route::YesMan
                && id == 0x157322
                && matches!(s.speaker_ref_id, 0x1164fa | 0x16a21e)
                && active(view, id, 22)
                && view.rpg.get_global(view.esm, 0x132f38) == 1.
            {
                match info.form_id {
                    0x157c20 => rank = rank.max(29),
                    0x157c3e | 0x157c27 | 0x157c25 => return None,
                    _ if c.dial_id == 0x157c0e && info.linked_topics.contains(&0x157c0d) => {
                        rank = rank.max(28);
                    }
                    _ => {}
                }
            }
            if plan.route == Route::Legion
                && id == 0x129d14
                && s.speaker_ref_id == 0x121ff0
                && active(view, id, 25)
                && view.rpg.get_global(view.esm, 0x132f38) == 1.
                && info.form_id == 0x1529c9
            {
                rank = rank.max(29);
            }
            if plan.route == Route::YesMan && s.speaker_ref_id == 0x1164fa {
                // Ask about the chip before the general question about Benny.
                // Both lead to the repeatable casino reward. Only this path also
                // teaches the player the takeover topic in the same exchange.
                rank = rank.max(match edid {
                    "YesManIntro" => 20,
                    "VMQTopsVMQTopsYesManTopic000" => 21,
                    "YesManChip" => 22,
                    "YesManBenny" => 23,
                    "VMQTopsVMQTopsYesManTopic008" => 24,
                    "VMQTopsVMQTopsYesManTopic009" => 25,
                    // After the takeover is proposed, ask about the bunker
                    // before departing. The original follow-up offers the task.
                    "VMQTopsVMQTopsYesManTopic014" if active(view, 0x157321, 15) => 26,
                    "VMQTopsVMQTopsYesManTopic015" if active(view, 0x157321, 15) => 27,
                    // The greeting may already have taught the handoff. Topic
                    // 011 also has unrelated replies after its one-time link.
                    _ if id == 0x157321
                        && view.rpg.completed_objectives.contains(&(id, 50))
                        && !view.rpg.displayed_objectives.contains(&(id, 60))
                        && view.rpg.get_global(view.esm, 0x136fce) > 0.
                        && view.rpg.item_count(0x1164fb) > 0 =>
                    {
                        match info.form_id {
                            0x158270 => 29,
                            0x15826b => 28,
                            _ => 0,
                        }
                    }
                    _ => 0,
                });
            }
            if matches!(plan.route, Route::Legion | Route::YesMan | Route::House)
                && matches!(
                    edid,
                    "VFreeformTheFortVVulpesIncultaStripTopic002"
                        | "VFreeformTheFortvVMQ02AlerioStripTopic002"
                )
            {
                rank = rank.max(24);
            }
            if super::nellis::recruiting(view, &view.esm.quests[&id]) {
                rank = rank.max(super::nellis::dialogue_priority(edid));
            }
            if view.esm.quests[&id].edid == "VMS23"
                && active(view, id, 30)
                && matches!(
                    edid,
                    "VMS23VStreetDennisCrockerTopic006" | "VMS23VStreetDennisCrockerTopic021"
                )
            {
                rank = rank.max(15);
            }
            if view.esm.quests[&id].edid == "VMS29" {
                rank = rank.max(super::kings::priority(edid));
            }
            if view.esm.quests[&id].edid == "VMQ05" {
                rank = rank.max(super::republic::priority(edid));
                rank = rank.max(super::republic::offer(view, s.speaker_ref_id, info.form_id));
            } else if super::lucky38::investigating(view, id) {
                rank = rank.max(super::republic::omertas::priority(edid));
                rank = rank.max(super::republic::omertas::offer(
                    view,
                    s.speaker_ref_id,
                    info.form_id,
                ));
            }
            // Some of the casino's legitimate opportunities are with people
            // other than the marked target. Only consider the actual eligible
            // row selected by the game's dialogue menu for this speaker.
            if view.esm.quests[&id].edid == "VMQTops" {
                rank = rank.max(match edid {
                    // Ask for the hostages' release and honor the agreement.
                    "VFreeformBoulderCityBCJessupTopic022"
                    | "VFreeformBoulderCityBCJessupTopic042"
                        if view.rpg.skill(crate::Skill::Speech) >= 45 =>
                    {
                        16
                    }
                    "VFreeformBoulderCityBCLieutenantMonroeTopic015"
                    | "VFreeformBoulderCityBCLieutenantMonroeTopic031" => 16,
                    super::GREETER_TOPIC if view.rpg.skill(crate::Skill::Science) >= 80 => 12,
                    // The top-level list can also contain a skill reply from
                    // later in this chain. Ask the question before using it.
                    "SwankBennyBetrayalSpeech" => 18,
                    "VMQTopsVMQTopsSwankTopic015" | "VMQTopsVMQTopsSwankTopic018" => {
                        if !s.current_linked.contains(&c.dial_id) {
                            return None;
                        }
                        14
                    }
                    "VMQTopsVMQTopsSwankTopic011" => 12,
                    "VDialogueBennyBennyTopic012"
                        if s.talking_activator_ref.is_some()
                            && view.rpg.skill(crate::Skill::Speech) >= 50 =>
                    {
                        11
                    }
                    "VDialogueBennyBennyTopic022" if view.rpg.skill(crate::Skill::Speech) >= 35 => {
                        12
                    }
                    "VDialogueBennyBennyTopic024" if view.rpg.skill(crate::Skill::Speech) >= 50 => {
                        14
                    }
                    _ => 0,
                });
            }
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
        if let Some(device) = s.talking_activator_ref {
            println!(
                "[route] intercom {device:08X} speaker={:08X} current={:?}",
                s.speaker_ref_id, s.current_info_id
            );
        }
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
