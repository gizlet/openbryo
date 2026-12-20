//! Isolated area and timer check. Original dialogue results start both quest
//! scripts. The scenario uses no controller actions or fabricated timer flags.
use openbryo_formats::{
    esm::{eval_condition_with_esm, Condition, EsmIndex, CTDA_GET_IN_CELL, CTDA_GET_IN_CELL_PARAM},
    location::ReferenceLocation,
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    rpg::RpgState,
    save::SaveData,
    script::{get_quest_var, ScriptContext, ScriptVm, BLOCK_GAME_MODE, PLAYER_REF_ID},
};
use std::{env, path::PathBuf};

const PROTECTION: u32 = 0x131f08;
const TIMER: u32 = 0x1446af;
const VISITOR: u32 = 0x130dde;
const OUTSIDE: u32 = 0xddd3b;
const GLOBAL: u32 = 0x134ff5;
const EXT: u32 = 0x134ff4;
const INT: u32 = 0x134ff3;
const EMBASSY: u32 = 0x113c66;

// Read real office, power plant and embassy samples when supplied. The same
// cases also run directly from the indexed CELLs without any private saves.
fn conditions(esm: &EsmIndex) {
    let mut rpg = RpgState::default();
    let check = |rpg: &RpgState, cell, query, op| {
        let ctx = rpg.build_condition_context(0, None, false, Some(cell));
        let cond = Condition {
            operator: 0,
            comp_val: 1.0,
            func_id: op,
            param1: query,
            param2: 0,
            run_on: 2,
            reference: PLAYER_REF_ID,
        };
        eval_condition_with_esm(&cond, &ctx, esm)
    };
    for (cell, global, int, ext) in [
        (VISITOR, true, true, false),
        (0x1206d8, true, true, false),
        (0x175d68, true, true, false),
        (OUTSIDE, true, false, true),
        (EMBASSY, false, false, false),
    ] {
        for (group, expected) in [(GLOBAL, global), (INT, int), (EXT, ext)] {
            assert_eq!(
                check(&rpg, cell, group, CTDA_GET_IN_CELL),
                Some(expected),
                "{cell:x} against {group:x}"
            );
            assert_eq!(check(&rpg, cell, group, CTDA_GET_IN_CELL_PARAM), Some(false));
        }
        for op in [CTDA_GET_IN_CELL, CTDA_GET_IN_CELL_PARAM] {
            assert_eq!(check(&rpg, cell, cell, op), Some(true));
        }
    }
    let cell = |name: &str| {
        esm.interior_cells
            .iter()
            .chain(esm.worlds.iter().flat_map(|w| &w.cells))
            .find(|c| c.edid.eq_ignore_ascii_case(name))
            .unwrap()
            .form_id
    };
    for (a, b) in [
        ("TheFortSummit", "TheFortSum"),
        ("HooverDamIntPowerPlant01b", "HooverDamIntPowerPlant01"),
        ("HooverDamIntODeckStorage", "HooverDamIntODeck"),
        ("FreesideAtomicWranglerRoom", "FreesideAtomicWrangler"),
        ("OVWestSewers03c", "OVWestSewers03"),
        ("2EOVault21GiftShop", "2EOVault21"),
    ] {
        let (actual, query) = (cell(a), cell(b));
        assert_eq!(check(&rpg, actual, query, CTDA_GET_IN_CELL), Some(true));
        assert_eq!(check(&rpg, query, actual, CTDA_GET_IN_CELL), Some(false));
        assert_eq!(check(&rpg, actual, query, CTDA_GET_IN_CELL_PARAM), Some(false));
    }
    let mut count = 0;
    for q in [0x147885, 0x157321, 0x16a161] {
        for c in esm.quests[&q]
            .objectives
            .iter()
            .flat_map(|o| &o.target_conditions)
            .flat_map(|(_, cs)| cs)
            .filter(|c| c.func_id == CTDA_GET_IN_CELL_PARAM)
        {
            assert_eq!((c.param2, c.run_on, c.reference), (0, 2, PLAYER_REF_ID));
            assert!(matches!(c.param1, 0x12428e | 0x12428f));
            for here in [0x12428e, 0x12428f] {
                let ctx = rpg.build_condition_context(0, None, false, Some(here));
                let expected = if c.operator >> 5 == 0 {
                    (here == c.param1) == (c.comp_val == 1.0)
                } else {
                    assert_eq!(c.operator >> 5, 1);
                    (here == c.param1) != (c.comp_val == 1.0)
                };
                assert_eq!(eval_condition_with_esm(c, &ctx, esm), Some(expected));
            }
            count += 1;
        }
    }
    println!("{count} strict player-reference cell selectors");
    assert_eq!(count, 18);
    let mut samples = Vec::new();
    if let Some(p) = env::var_os("OPENBRYO_POWER_PLANT_SAVE") {
        let office = PathBuf::from(p);
        samples.push((office.with_extension("json.bak"), 0x1206d8, true));
        samples.push((office, 0x175d68, true));
    }
    if let Some(p) = env::var_os("OPENBRYO_EMBASSY_SAVE") {
        samples.push((PathBuf::from(p), EMBASSY, false));
    }
    for (path, expected, part_of_dam) in samples {
        let text = std::fs::read_to_string(&path).unwrap();
        let save = SaveData::from_json(&text).unwrap();
        assert_eq!(cell(&save.cell_spec), expected);
        rpg = save.into_rpg_state(esm);
        assert_eq!(check(&rpg, expected, GLOBAL, CTDA_GET_IN_CELL), Some(part_of_dam));
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }
}

fn area(esm: &EsmIndex) {
    let door = esm
        .door_portals
        .iter()
        .find(|d| d.door_ref_id == 0x131519)
        .unwrap();
    let world = esm.world_for_cell_id(OUTSIDE).unwrap();
    let pos = door.dest_pos;
    let exterior = ReferenceLocation::at(Some(esm), None, Some(world.form_id), Some(pos));
    assert_eq!(exterior.cell, Some(OUTSIDE));
    let mut rpg = RpgState::default();
    let mut ctx = ScriptContext {
        current_cell_id: Some(VISITOR),
        is_interior: true,
        current_hour: 12.0,
        seconds_passed: 0.25,
        ..Default::default()
    };
    std::sync::Arc::make_mut(&mut rpg.world_snapshot).loaded = true;
    for (id, actor) in [(0x136dce, 0x1206fe), (0x1446a7, 0x13721f)] {
        let info = esm.dialogue().infos.iter().find(|i| i.form_id == id).unwrap();
        ctx.owner_id = id;
        ctx.self_ref_id = actor;
        ctx.self_base_id = esm.persistent_actors[&actor].base_id;
        for block in info.result_scripts.iter().chain(&info.end_scripts) {
            let report = ScriptVm::execute_compiled(block, esm, &mut rpg, &ctx);
            assert!(
                report.unknown_opcodes.is_empty(),
                "unsupported INFO {id:x} command"
            );
        }
    }
    assert_eq!(rpg.quest_stage(PROTECTION), 10);
    assert_eq!(get_quest_var(esm, &rpg, TIMER, "bRunTimer"), Some(1.0));
    ctx.block_filter = Some(BLOCK_GAME_MODE);
    let step = |qid: u32, ctx: &mut ScriptContext, rpg: &mut RpgState| {
        ctx.owner_id = qid;
        ctx.self_ref_id = qid;
        ctx.self_base_id = qid;
        let script = &esm.scripts[&esm.quests[&qid].script_id.unwrap()];
        let r = ScriptVm::execute_script_record(script, esm, rpg, ctx.clone());
        assert!(r.unknown_opcodes.is_empty(), "unsupported quest {qid:x} command");
    };
    for _ in 0..32 {
        step(TIMER, &mut ctx, &mut rpg);
        if get_quest_var(esm, &rpg, PROTECTION, "bQuestTimerActive") == Some(1.0) {
            break;
        }
    }
    assert_eq!(
        get_quest_var(esm, &rpg, PROTECTION, "bQuestTimerActive"),
        Some(1.0)
    );
    step(PROTECTION, &mut ctx, &mut rpg);
    assert_eq!(
        rpg.quest_stage(PROTECTION),
        10,
        "leaving the visitor center too early"
    );
    ctx.current_cell_id = Some(OUTSIDE);
    ctx.current_worldspace_id = Some(world.form_id);
    ctx.player_pos = pos;
    ctx.is_interior = false;
    step(PROTECTION, &mut ctx, &mut rpg);
    assert_eq!(rpg.quest_stage(PROTECTION), 10, "deck incorrectly left the area");
    ctx.current_worldspace_id = None;
    ctx.is_interior = true;
    ctx.current_cell_id = None;
    step(PROTECTION, &mut ctx, &mut rpg);
    assert_eq!(
        rpg.quest_stage(PROTECTION),
        10,
        "unresolved location is not a departure"
    );
    ctx.current_cell_id = Some(EMBASSY);
    std::sync::Arc::make_mut(&mut rpg.world_snapshot).player_entering_space = true;
    step(PROTECTION, &mut ctx, &mut rpg);
    assert_eq!(
        rpg.quest_stage(PROTECTION),
        10,
        "a transfer still in progress is not a departure"
    );
    std::sync::Arc::make_mut(&mut rpg.world_snapshot).player_entering_space = false;
    step(PROTECTION, &mut ctx, &mut rpg);
    assert_eq!(rpg.quest_stage(PROTECTION), 120);
    assert_eq!(get_quest_var(esm, &rpg, PROTECTION, "bDoOnce"), Some(1.0));
    println!("Protection timer stayed at 10 inside and on the deck, then failed at 120 after departure");
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA, OPENBRYO_LOCALIZED_ESM and OPENBRYO_DATA with a translated standalone pack"]
fn real_protection_timer_observes_interior_and_exterior_area_membership() {
    let mut expected = None;
    for name in ["OPENBRYO_SOURCE_DATA", "OPENBRYO_LOCALIZED_ESM", "OPENBRYO_DATA"] {
        let root = PathBuf::from(env::var_os(name).unwrap());
        let esm = match name {
            "OPENBRYO_SOURCE_DATA" => EsmIndex::open(root.join("FalloutNV.esm")).unwrap(),
            "OPENBRYO_LOCALIZED_ESM" => EsmIndex::open(root).unwrap(),
            _ => PackedDataset::try_open(root)
                .unwrap()
                .unwrap()
                .load_esm_index()
                .unwrap(),
        };
        let title = |id| {
            &esm.interior_cells
                .iter()
                .find(|c| c.form_id == id)
                .unwrap()
                .full_name
        };
        println!("{name} {}/{}/{}", title(GLOBAL), title(INT), title(EXT));
        // Compare the membership sets themselves across locales, including all
        // unnamed exterior records and overlapping names outside the Dam.
        let scopes = [
            GLOBAL, INT, EXT, 0x143827, 0x1206d8, VISITOR, 0x140c31, 0x13396d, 0x110f2b, 0x153680, 0x10fdeb,
        ];
        let mut hits = Vec::new();
        for cell in esm
            .interior_cells
            .iter()
            .chain(esm.worlds.iter().flat_map(|w| &w.cells))
        {
            let here = ReferenceLocation::at(Some(&esm), Some(cell.form_id), cell.world_form_id, None);
            for scope in scopes {
                if scope != cell.form_id && here.in_cell(Some(&esm), scope).unwrap() {
                    hits.push((scope, cell.form_id));
                }
            }
        }
        hits.sort_unstable();
        println!(
            "{} non-exact named CELL matches across the referenced prefixes",
            hits.len()
        );
        if let Some(matched) = &expected {
            assert_eq!(matched, &hits);
        } else {
            assert_eq!(hits.len(), 101);
            expected = Some(hits);
        }
        area(&esm);
        conditions(&esm);
    }
}
