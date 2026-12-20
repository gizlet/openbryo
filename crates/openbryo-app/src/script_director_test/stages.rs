//! Component checks only. Every invocation uses a fresh state, never a pilot save.
use openbryo_formats::esm::{EsmIndex, QuestRecord, QuestStage};
use openbryo_world::rpg::RpgState;
use openbryo_world::script::{run_quest_stage, PLAYER_REF_ID};

fn quest<'a>(esm: &'a EsmIndex, name: &str) -> Result<&'a QuestRecord, String> {
    esm.find_quest_by_edid(name)
        .ok_or_else(|| format!("missing {name}"))
}

fn stage(q: &QuestRecord, index: i16) -> Result<&QuestStage, String> {
    q.stages
        .iter()
        .find(|s| s.index == index)
        .ok_or_else(|| format!("missing {} {index}", q.edid))
}

fn completed(rpg: &RpgState, id: u32) -> bool {
    rpg.quests.iter().any(|q| q.quest_id == id && q.completed) && !rpg.failed_quests.contains(&id)
}

fn check_quest_speakers(esm: &EsmIndex) -> Result<(), String> {
    let db = esm.dialogue();
    let doctors = db
        .infos
        .iter()
        .find(|i| i.form_id == 0x377fe)
        .ok_or("missing doctor reply")?;
    let town = db
        .infos
        .iter()
        .find(|i| i.form_id == 0x15d8aa)
        .ok_or("missing settler reply")?;
    if !doctors.conditions.is_empty() || !town.conditions.is_empty() {
        return Err("expected replies guarded solely by QUST".into());
    }
    let mut state = RpgState::default();
    let context = |state: &RpgState, name: &str| {
        let actor = esm
            .find_npc_by_edid(name)
            .ok_or_else(|| format!("missing {name}"))?;
        Ok::<_, String>(state.build_condition_context_for_actor(
            esm,
            actor.form_id,
            actor.race_id,
            false,
            None,
        ))
    };
    let settler = context(&state, "GSSettlerAAM")?;
    if !town.conditions_pass(&settler, esm)
        || doctors.conditions_pass(&settler, esm)
        || !doctors.conditions_pass(&context(&state, "2CDocSawbones")?, esm)
        || doctors.conditions_pass(&context(&state, "DocMitchell")?, esm)
    {
        return Err("quest-wide faction and voice gates disagreed with the speakers".into());
    }
    state
        .faction_runtime
        .set_membership(settler.speaker_ref_id, 0x16311a, None);
    if town.conditions_pass(&context(&state, "GSSettlerAAM")?, esm) {
        return Err("removed dialogue faction still eligible".into());
    }
    Ok(())
}

pub(super) fn check(esm: &EsmIndex) -> Result<(), String> {
    check_quest_speakers(esm)?;
    let q = quest(esm, "VMS20")?;
    let id = q.form_id;
    let rows = &stage(q, 100)?.entries;
    let ncr = esm
        .find_reputation_by_edid("RepNVNCR")
        .ok_or("missing NCR reputation")?
        .form_id;
    let khans = esm
        .find_reputation_by_edid("RepNVGreatKhans")
        .ok_or("missing Khan reputation")?
        .form_id;
    if rows.len() != 5
        || rows
            .iter()
            .any(|r| r.conditions.len() != 1 || r.result_scripts.len() != 1)
    {
        return Err("VMS20 lost a conditional stage entry".into());
    }
    for (ordinal, (value, ncr_points, khan_points)) in [
        (1, 15.0, 15.0),
        (2, 1.0, 15.0),
        (5, 0.0, 15.0),
        (4, 5.0, 0.0),
        (3, 0.0, 15.0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut state = RpgState::default();
        state.script_locals.insert((id, 35), value as f32);
        let report = run_quest_stage(esm, &mut state, id, 100);
        let points = |rep| {
            state
                .reputations
                .get(&rep)
                .map_or(0.0, |(fame, infamy)| fame + infamy)
        };
        let karma = state
            .script_locals
            .get(&(PLAYER_REF_ID, 0xff20))
            .copied()
            .unwrap_or(0.0);
        let hostile = [(0x11c2c8, 0x110fe9, true), (0x110fe9, 0x1b2a4, true)];
        let expected: &[_] = if value == 2 { &hostile } else { &[] };
        if report.xp_awarded != 300
            || !report.unknown_opcodes.is_empty()
            || report.faction_reactions != expected
            || points(ncr) != ncr_points
            || points(khans) != khan_points
            || karma != if value == 1 { 100.0 } else { 0.0 }
            || !completed(&state, id)
            || !state.stopped_quests.contains(&id)
            || !state
                .quests
                .iter()
                .any(|p| p.quest_id == id && p.objective == rows[ordinal].log_entry)
        {
            return Err(format!("VMS20 case {value}: XP {}, karma {karma}, reputation {}/{}, reactions {:?}, unknown {:?}",
                report.xp_awarded, points(ncr), points(khans), report.faction_reactions, report.unknown_opcodes));
        }
        state.script_locals.insert((id, 35), 2.0);
        let again = run_quest_stage(esm, &mut state, id, 100);
        if again.xp_awarded != 0
            || !again.reputation_changes.is_empty()
            || !again.faction_reactions.is_empty()
            || !state
                .quests
                .iter()
                .any(|p| p.quest_id == id && p.objective == rows[ordinal].log_entry)
        {
            return Err(format!("VMS20 repeated a completed result for {value}"));
        }
    }
    let mut none = RpgState::default();
    let no_match = run_quest_stage(esm, &mut none, id, 100);
    if no_match.xp_awarded != 0
        || completed(&none, id)
        || !none.reputations.is_empty()
        || !no_match.faction_reactions.is_empty()
        || none.stopped_quests.contains(&id)
    {
        return Err("VMS20 granted an outcome without a matching variable".into());
    }
    for (name, global, xp) in [("VMQHouse2", 0x132f3c, 500), ("VMQHouse4", 0x132f3d, 0)] {
        let id = quest(esm, name)?.form_id;
        for enabled in [false, true] {
            let mut state = RpgState::default();
            state.globals.insert(global, u8::from(enabled) as f32);
            let report = run_quest_stage(esm, &mut state, id, 100);
            if completed(&state, id) != enabled
                || report.xp_awarded != if enabled { xp } else { 0 }
                || state.completed_stages.contains(&(0x1132ef, 10)) != (enabled && xp != 0)
            {
                return Err(format!("{name} completion mismatch at global {enabled}"));
            }
        }
    }
    let tops = quest(esm, "VMQTops")?;
    let logs = &stage(tops, 20)?.entries;
    if logs.len() != 2 || logs[0].log_entry == logs[1].log_entry {
        return Err("VMQTops lost alternate journal entries".into());
    }
    let mut state = RpgState::default();
    for (i, row) in logs.iter().enumerate() {
        if i != 0 {
            state.script_locals.insert((tops.form_id, 17), i as f32);
        }
        run_quest_stage(esm, &mut state, tops.form_id, 20);
        if !state
            .quests
            .iter()
            .any(|q| q.quest_id == tops.form_id && q.objective == row.log_entry)
        {
            return Err(format!("VMQTops journal mismatch for repeat {i}"));
        }
    }
    let other = quest(esm, "VMS33")?.form_id;
    for choice in 1..=3 {
        let mut state = RpgState::default();
        state.script_locals.insert((other, choice), 1.0);
        let report = run_quest_stage(esm, &mut state, other, 100);
        let delta: f32 = report
            .reputation_changes
            .iter()
            .map(|r| r.delta_points)
            .sum();
        if report.xp_awarded != 100
            || delta != [0.0, 3.0, 0.0, 1.0][choice as usize]
            || !completed(&state, other)
        {
            return Err(format!("VMS33 outcome mismatch for local {choice}"));
        }
    }
    let tutorial = quest(esm, "CGTutorial")?.form_id;
    let mut state = RpgState::default();
    for (index, want) in [
        (2, vec![0x7e126, 0x98719]),
        (212, vec![0x72358]),
        (82, vec![0xabf9e]),
        (84, vec![0xabf9e]),
    ] {
        let got: Vec<_> = run_quest_stage(esm, &mut state, tutorial, index)
            .queued_messages
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        if got != want {
            return Err(format!(
                "CGTutorial {index} platform/inventory mismatch {got:x?}"
            ));
        }
    }
    state.add_item(esm, 0x421c, 1);
    for index in [82, 84] {
        if !run_quest_stage(esm, &mut state, tutorial, index)
            .queued_messages
            .is_empty()
        {
            return Err(format!("CGTutorial {index} ignored carried item"));
        }
    }
    let ede = quest(esm, "vDialogueEDE")?.form_id;
    let followers = quest(esm, "VNPCFollowers")?.form_id;
    for (hired, days, busy, logs, package) in [
        (0.0, 5.0, 0.0, 0.0, None),
        (1.0, 4.0, 0.0, 0.0, None),
        (1.0, 5.0, 1.0, 0.0, None),
        (1.0, 5.0, 0.0, 0.0, Some(0x15882d)),
        (1.0, 5.0, 0.0, 1.0, Some(0x15882e)),
    ] {
        let mut state = RpgState::default();
        state.script_locals.extend([
            ((followers, 30), hired),
            ((ede, 10), days),
            ((0x1732d1, 16), busy),
            ((ede, 1), logs),
        ]);
        let report = run_quest_stage(esm, &mut state, ede, 10);
        if report
            .script_packages
            .iter()
            .find(|p| p.0 == 0x1732d1)
            .and_then(|p| p.1)
            != package
            || state.completed_stages.contains(&(ede, 20)) != (logs == 1.0)
        {
            return Err(format!(
                "companion log gate {hired}/{days}/{busy}/{logs}: {:?}",
                report.script_packages
            ));
        }
    }
    let rumble = stage(quest(esm, "ControlRumble")?, 0)?;
    if rumble.result_scripts().count() != 5
        || rumble.entries.iter().any(|e| !e.conditions.is_empty())
    {
        return Err("unconditional result scripts lost".into());
    }
    println!("[PASS] Conditional QSDT results: VMS20 five choices at 300 XP, no-match and repeat, VMS33, House globals, Tops journals, companion, tutorial and unconditional rows");
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires the original local master or a translated copy in OPENBRYO_ESM"]
fn master_and_encoded_index_agree_on_every_quest_entry() {
    let source = std::path::PathBuf::from(std::env::var_os("OPENBRYO_ESM").unwrap());
    let original = EsmIndex::open(&source).unwrap();
    check(&original).unwrap();
    let bytes = openbryo_pack::obidx::encode_esm_index(&original);
    let baked = openbryo_pack::obidx::decode_esm_index(&bytes, source).unwrap();
    assert_eq!(original.quests.len(), baked.quests.len());
    for (id, quest) in &original.quests {
        assert_eq!(
            quest.conditions, baked.quests[id].conditions,
            "{}",
            quest.edid
        );
        assert_eq!(quest.stages, baked.quests[id].stages, "{}", quest.edid);
        assert_eq!(
            quest.objectives, baked.quests[id].objectives,
            "{}",
            quest.edid
        );
    }
    check(&baked).unwrap();
    println!(
        "Matched {} quest records and {} stages",
        original.quests.len(),
        original
            .quests
            .values()
            .map(|q| q.stages.len())
            .sum::<usize>()
    );
}
