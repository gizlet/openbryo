//! Opt-in verification of released FNV DIAL connections, scripts and voice keys.
//! All state is isolated. The old pack and both source masters stay read-only.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_pack::{runtime::PackedDataset, shared_infos};
use openbryo_world::rpg::{DialogueSession, RpgState};
use std::collections::HashSet;

const SPEAKER: u32 = 0x125bb5;
const LUCKY_38_REF: u32 = 0x1264c5;
const LUCKY_38_CELL: u32 = 0x16e715;
const QUEST: u32 = 0x116b58;
const CHIP: u32 = 0x1164fb;
const RETURN: u32 = 0x118fd1;
const TRANSFER: u32 = 0x120f26;
const OFFER: u32 = 0x11a0ec;
const FOLLOW_UPS: [(u32, u32, u32); 3] = [
    (0x12280d, 0x120f08, 0x120eeb),
    (0x12280c, 0x120f03, 0x120eea),
    (0x12280b, 0x120f00, 0x120ee9),
];

fn returning(esm: &EsmIndex) -> (RpgState, DialogueSession) {
    // These are the actual GetQuestVariable slots and player inventory gates.
    let mut rpg = RpgState::default();
    rpg.script_locals.insert((QUEST, 3), 1.0);
    rpg.script_locals.insert((QUEST, 1), 2.0);
    rpg.add_item(esm, CHIP, 1);
    let (d, report) = DialogueSession::start_interactive(
        esm,
        &mut rpg,
        LUCKY_38_REF,
        SPEAKER,
        "",
        None,
        true,
        Some(LUCKY_38_CELL),
        12.0,
    );
    assert!(report.unknown_opcodes.is_empty());
    assert_eq!(d.current_info_id, Some(RETURN));
    (rpg, d)
}

fn choose(esm: &EsmIndex, rpg: &mut RpgState, d: &mut DialogueSession, topic: u32, id: u32) {
    while d.advance_page() {}
    d.selected = d.choices.iter().position(|c| c.dial_id == topic).unwrap();
    let choice = &d.choices[d.selected];
    assert_eq!(choice.info_form_id, Some(id));
    assert_eq!(
        choice.prompt,
        esm.dialogue().topics[&topic].full_name.trim()
    );
    let result = d.choose_selected_with_scripts(esm, rpg, 12.0);
    assert!(result.script_report.unknown_opcodes.is_empty());
    assert_eq!((d.current_dial_id, d.current_info_id), (topic, Some(id)));
    assert!(d.visited_dials.contains(&topic));
}

/// The original suite robot is the second of two permitted subjects for a
/// linked follow-up. Start with an isolated menu and let the conversation
/// reveal each next topic. Never pre-populate the player's learned topics.
fn check_bunker_offer(esm: &EsmIndex) {
    const OFFER: u32 = 0x1588ce;
    const RESULT: u32 = 0x132f3c;
    const FIND_BUNKER: (u32, i32) = (0x16a161, 40);
    let mut state = RpgState::new_game(esm);
    let actor = &esm.persistent_actors[&0x1164fa];
    assert_eq!(actor.base_id, 0x1164f9);
    let (mut menu, greeting) = DialogueSession::start_interactive(
        esm,
        &mut state,
        0x1164fa,
        actor.base_id,
        "",
        None,
        true,
        Some(0x10e429),
        12.,
    );
    assert!(greeting.unknown_opcodes.is_empty());
    for (topic, reply) in [
        (0x1164e5, 0x1164ee),
        (0x1164df, 0x1164f0),
        (0x1164e2, 0x1164ec),
        (0x1164e3, 0x1164e6),
        (0x1164dd, 0x1164f5),
        (0x157c16, 0x157c46),
        (0x157c15, 0x157c37),
        (0x1588cf, 0x1588d4),
    ] {
        assert!(!menu.choices.iter().any(|c| c.dial_id == OFFER));
        assert!(
            menu.choices.iter().any(|c| c.dial_id == topic),
            "missing {topic:08X} after {:?} in {:?}",
            menu.current_info_id,
            menu.choices
        );
        choose(esm, &mut state, &mut menu, topic, reply);
    }
    assert!(!state.displayed_objectives.contains(&FIND_BUNKER));
    while menu.advance_page() {}
    let mut stale = menu.clone();
    let mut changed = state.clone();
    changed.globals.insert(RESULT, 1.);
    stale.selected = stale
        .choices
        .iter()
        .position(|c| c.dial_id == OFFER)
        .unwrap();
    stale.choose_selected_with_scripts(esm, &mut changed, 12.);
    assert!(!changed.displayed_objectives.contains(&FIND_BUNKER));
    assert!(!stale.choices.iter().any(|c| c.dial_id == OFFER));
    choose(esm, &mut state, &mut menu, OFFER, 0x1588d3);
    let report = menu.flush_end_scripts(esm, &mut state, 12.);
    assert!(report.unknown_opcodes.is_empty());
    assert!(state.displayed_objectives.contains(&FIND_BUNKER));
    assert!(!state.completed_objectives.contains(&FIND_BUNKER));
}

fn check_paths(esm: &EsmIndex) {
    check_bunker_offer(esm);
    let db = esm.dialogue();
    assert_eq!(db.shared_infos().len(), 1791);
    assert_eq!(
        db.shared_infos().values().map(Vec::len).sum::<usize>(),
        2432
    );
    let mut targets = HashSet::new();
    for (&topic, links) in db.shared_infos() {
        let mut seen = HashSet::new();
        for &idx in &db.topic_infos[&topic] {
            assert!(seen.insert(db.infos[idx].form_id));
        }
        for link in links {
            assert!(seen.contains(&link.info_id));
            targets.insert(link.info_id);
        }
    }
    assert_eq!(targets.len(), 1307);
    let info_ids = |topic| {
        db.topic_infos[&topic]
            .iter()
            .map(|&i| db.infos[i].form_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(info_ids(0x11a0ea), [0x126d93, 0x14eab9]);
    assert_eq!(info_ids(0x120efb), [0x120f0a, 0x126d88]);
    assert_eq!(info_ids(0x105cfe), [0x13000c, 0x1093c3, 0x105d05]);
    assert_eq!(info_ids(0xea278), [0xea286]); // INFC without an INFX
    let (mut rpg, mut d) = returning(esm);
    let caps = rpg.caps;
    assert_eq!(
        d.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(),
        [OFFER, 0x11a0ea, 0x120efb, 0x120efa]
    );
    let mut stale = d.clone();
    choose(esm, &mut rpg, &mut d, OFFER, TRANSFER);
    assert!(rpg.said_infos.contains(&TRANSFER));
    assert_eq!(rpg.item_count(CHIP), 0);
    assert_eq!(rpg.caps, caps + 1000);
    for number in 1..=4 {
        assert_eq!(
            d.current_voice_line(),
            Some((QUEST, 0xc8, TRANSFER, number))
        );
        assert_eq!(d.advance_page(), number < 4);
    }
    let end = d.flush_end_scripts(esm, &mut rpg, 12.0);
    assert!(end.unknown_opcodes.is_empty());
    assert_eq!(rpg.globals.get(&0x120f2e), Some(&1.0));
    assert!(d.current_end_scripts.is_empty());
    stale.choose_selected_with_scripts(esm, &mut rpg, 12.0);
    assert_eq!(rpg.caps, caps + 1000);
    assert_eq!(stale.current_info_id, Some(RETURN));
    let (mut rpg, mut d) = returning(esm);
    assert!(rpg.remove_item(CHIP, 1));
    d.choose_selected_with_scripts(esm, &mut rpg, 12.0);
    assert_eq!(rpg.caps, caps);
    assert!(!rpg.said_infos.contains(&TRANSFER));
    assert!(!d.choices.iter().any(|c| c.dial_id == OFFER));
    // Follow actual TCLT choices all the way to the alternate payment branch.
    for (topic, info, parent) in FOLLOW_UPS {
        let (mut rpg, mut d) = returning(esm);
        for (next, reply) in [
            (0x120efa, 0x120f24),
            (0x120ef9, 0x120efe),
            (0x120ef8, 0x120f0e),
        ] {
            choose(esm, &mut rpg, &mut d, next, reply);
        }
        assert_eq!(
            d.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(),
            FOLLOW_UPS.map(|r| r.0)
        );
        choose(esm, &mut rpg, &mut d, topic, info);
        assert_eq!(d.current_voice_line(), Some((QUEST, parent, info, 1)));
        assert!(d.current_is_goodbye);
        assert_eq!(rpg.item_count(CHIP), 0);
    }
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA, OPENBRYO_DATA (full v35 pack), optional OPENBRYO_LOCALIZED_ESM"]
fn released_shared_infos_match_source_and_standalone_pack() {
    let raw = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let pack = PackedDataset::try_open(std::env::var_os("OPENBRYO_DATA").unwrap())
        .unwrap()
        .unwrap();
    let mut packed = pack.load_esm_index().unwrap();
    let (table, ordering) = {
        let esm = EsmIndex::open_at_path(&raw.find_plugin("FalloutNV.esm").unwrap()).unwrap();
        check_paths(&esm);
        let vt = esm.resolve_actor_voice_type(SPEAKER, true).unwrap();
        let mut voices = 0;
        for (topic, id, parent) in FOLLOW_UPS.into_iter().chain([(OFFER, TRANSFER, 0xc8)]) {
            let db = esm.dialogue();
            let row = &db.infos[db.topic_infos[&topic][0]];
            assert_eq!((row.form_id, row.dial_id), (id, parent));
            assert_eq!((row.result_scripts.len(), row.end_scripts.len()), (1, 1));
            for &number in &row.response_numbers {
                let path = raw
                    .find_voice_ogg_in_plugins(&esm.loaded_plugins, vt, id, number, None)
                    .unwrap();
                let (_, bytes) = pack
                    .voices()
                    .unwrap()
                    .read_voice(vt, id, number)
                    .unwrap()
                    .unwrap();
                assert!(!bytes.is_empty() && raw.read(&path).unwrap() == bytes);
                voices += 1;
            }
        }
        assert_eq!(voices, 11);
        (
            shared_infos::encode(&esm).unwrap(),
            esm.dialogue().topic_infos.clone(),
        )
    };
    let before = packed.dialogue().infos.len();
    if packed.dialogue().shared_infos().is_empty() {
        let (_, old) = returning(&packed);
        assert_eq!(
            old.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(),
            [0x120efb, 0x120efa]
        );
    } else {
        assert!(shared_infos::encode(&packed).unwrap() == table);
    }
    shared_infos::apply(&mut packed, &table).unwrap();
    assert_eq!(packed.dialogue().infos.len(), before);
    assert!(packed.dialogue().topic_infos == ordering);
    check_paths(&packed);
    drop(packed);
    if let Some(path) = std::env::var_os("OPENBRYO_LOCALIZED_ESM") {
        let translated = EsmIndex::open_at_path(path).unwrap();
        assert!(shared_infos::encode(&translated).unwrap() == table);
        assert!(translated.dialogue().topic_infos == ordering);
        check_paths(&translated);
    }
}
