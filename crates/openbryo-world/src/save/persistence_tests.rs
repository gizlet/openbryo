use super::*;

const A: u32 = 0x0100_0123;
const B: u32 = 0x0200_0123;
const CREATED: u32 = 0xff00_0801;

fn order() -> [String; 3] {
    ["base.esm".into(), "one.esp".into(), "two.esp".into()]
}

fn snapshot(state: &RpgState) -> SaveData {
    SaveData::from_runtime("Cell", "World", [0.0; 3], 0.0, 0.0, true, 8.0, state)
        .with_loaded_plugins(&order())
        .with_metadata("Test", "Cell", "", 60, 1_700_000_000)
}

#[test]
fn v14_migrates_destroyed_refs_and_reserves_created_ids_before_resaving() {
    // No v15 spawn table, RNG or faction keys. A script still holds a created reference.
    let mut old = SaveData::from_json(
        r#"{
        "version":14, "cell_spec":"Cell", "hour":14.25,
        "loaded_plugins":["base.esm","two.esp","one.esp"],
        "destroyed_refs":[42,16777507], "broken_bottles":[42,33554723,33554723],
        "script_ref_locals":[[16777507,9,4278192129]], "notes":[33554723],
        "dead_ref_bases":[[4278192128,33554723]], "completed_stages":[[16777507,23]]
    }"#,
    )
    .unwrap();
    assert_eq!(old.version, 14);
    assert!(old.remap_form_ids_for_load_order(&order()).is_empty());
    let esm = empty_esm();
    let state = old.into_rpg_state(&esm);
    assert_eq!(state.destroyed_refs, HashSet::from([42, A, B]));
    assert_eq!(state.script_ref_locals[&(B, 9)], CREATED);
    assert_eq!(state.dead_ref_bases[&(CREATED - 1)], A);
    assert_eq!(state.next_spawn_ref_id, CREATED + 1);
    assert_eq!(state.rng_seed, RpgState::default().rng_seed);
    assert_eq!(state.game_hour, 14.25);
    assert!(state.spawned_refs.is_empty());
    assert!(state.completed_stages.contains(&(B, 23)));
    assert!(state.notes.contains(&A));
    let current = snapshot(&state);
    assert_eq!(current.version, 15);
    assert_eq!(current.destroyed_refs, [42, A, B]);
    let text = current.to_json();
    assert!(!text.contains("broken_bottles"));
    assert_eq!(SaveData::from_json(&text).unwrap(), current);
}

#[test]
fn remap_is_reversible_and_does_not_alias_a_missing_plugin() {
    let mut rpg = RpgState::default();
    rpg.spawned_refs.insert(CREATED, A);
    rpg.next_spawn_ref_id = CREATED + 1;
    rpg.script_ref_locals.insert((CREATED, 1), B);
    rpg.script_ref_locals.insert((A, 2), CREATED);
    rpg.actor_equipped.insert(CREATED, vec![B, A]);
    rpg.faction_runtime.set_membership(CREATED, B, None);
    rpg.faction_runtime.modifier_overrides.insert((A, B), -3);
    rpg.faction_runtime.cleared.insert(CREATED);
    rpg.actor_killers.insert(B, CREATED);
    rpg.dynamic_form_lists.insert(A, vec![B, CREATED, 9]);
    rpg.inventory.push(InventoryItem::new(A, B));
    let original = snapshot(&rpg);
    let mut sd = original.clone();
    let swapped = ["BASE.esm".into(), "Two.esp".into(), "ONE.esp".into()];
    assert!(sd.remap_form_ids_for_load_order(&swapped).is_empty());
    assert_eq!(sd.spawned_refs, [(CREATED, B)]);
    assert_eq!(sd.actor_equipped, [(CREATED, vec![(A, 1), (B, 1)])]);
    assert_eq!(sd.script_ref_locals, [(B, 2, CREATED), (CREATED, 1, A)]);
    assert_eq!(sd.actor_killers, [(A, CREATED)]);
    assert_eq!(sd.faction_memberships, [(CREATED, vec![(A, 127)])]);
    assert_eq!(sd.faction_modifier_overrides, [(B, vec![(A, 999_997)])]);
    assert_eq!(sd.dynamic_form_lists, [(B, vec![A, CREATED, 9])]);
    assert_eq!(sd.inventory, [(B, B)]);
    assert!(sd.remap_form_ids_for_load_order(&swapped).is_empty());
    assert!(sd.remap_form_ids_for_load_order(&order()).is_empty());
    assert_eq!(sd, original);
    for bad in [
        vec!["base.esm".into(), "two.esp".into()],
        vec!["base.esm".into(), "two.esp".into(), "TWO.esp".into()],
        vec!["other.esm".into(), "one.esp".into(), "two.esp".into()],
    ] {
        assert!(!sd.remap_form_ids_for_load_order(&bad).is_empty());
        assert_eq!(sd, original, "failed remap changed the save");
    }
    let mut extended = order().to_vec();
    extended.push("three.esp".into());
    assert!(sd.remap_form_ids_for_load_order(&extended).is_empty());
    assert_eq!(sd.loaded_plugins, extended);
}

#[test]
fn v15_preserves_rng_cursor_precision_and_created_references() {
    let mut rpg = RpgState::default();
    rpg.spawned_refs.insert(CREATED, A);
    rpg.next_spawn_ref_id = CREATED;
    rpg.rng_seed = 0;
    rpg.rng_epoch = u64::MAX - 100;
    rpg.script_locals.insert((A, 1), 0.000_009_7);
    rpg.inventory.push(InventoryItem {
        form_id: B,
        count: 1,
        condition: 99.993,
    });
    let saved = snapshot(&rpg);
    let loaded = SaveData::from_json(&saved.to_json())
        .unwrap()
        .into_rpg_state(&empty_esm());
    assert_eq!(loaded.next_spawn_ref_id, CREATED + 1);
    assert_eq!(loaded.rng_epoch, rpg.rng_epoch);
    assert_eq!(loaded.rng_seed, rpg.rng_seed);
    assert_eq!(loaded.combat_rng_seed(), rpg.combat_rng_seed());
    assert_eq!(loaded.script_locals, rpg.script_locals);
    assert_eq!(loaded.inventory, rpg.inventory);
}

// Tests never resolve a real save directory. Only remove a directory we created exclusively.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        // Two threads can read the same clock tick. An old process can also
        // leave a directory behind, so never assume a candidate is ours.
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("openbryo-save-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("failed to create {}: {e}", path.display()),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn damaged_primary_recovers_without_mutating_either_generation() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let slot = SaveSlotId::Manual(2);
    let old = snapshot(&RpgState::default());
    let primary = SaveManager::save_to_slot(dir, slot, &old).unwrap();
    let old_bytes = fs::read(&primary).unwrap();
    let mut newer = old.clone();
    newer.saved_at_unix += 100;
    newer.caps = 1234;
    SaveManager::save_to_slot(dir, slot, &newer).unwrap();
    let backup = dir.join("slot_2.json.bak");
    assert_eq!(fs::read(&backup).unwrap(), old_bytes);
    let fresh = fs::read_to_string(&primary).unwrap();
    let changed = fresh.replace("\"caps\": 1234", "\"caps\": 1235");
    assert_ne!(changed, fresh);
    assert!(json::parse_str(&changed).is_ok());
    assert!(SaveData::from_json(&changed)
        .unwrap_err()
        .contains("checksum"));
    // Even a complete uncommitted temp must not supersede a committed generation.
    fs::write(dir.join(".slot_2.json.tmp"), &fresh).unwrap();
    for bytes in [
        &fresh.as_bytes()[..fresh.len() / 2],
        changed.as_bytes(),
        b"{}",
        b"\xff\x00",
    ] {
        fs::write(&primary, bytes).unwrap();
        assert_eq!(SaveManager::load_from_slot(dir, slot).unwrap(), old);
        assert_eq!(SaveData::read_from_file(&primary).unwrap(), old);
        assert_eq!(
            SaveManager::latest_slot(dir).unwrap().saved_at_unix,
            old.saved_at_unix
        );
        assert_eq!(fs::read(&primary).unwrap(), bytes);
        assert_eq!(fs::read(&backup).unwrap(), old_bytes);
    }
    newer.caps += 5;
    SaveManager::save_to_slot(dir, slot, &newer).unwrap();
    assert_eq!(SaveManager::load_from_slot(dir, slot).unwrap(), newer);
    assert_eq!(fs::read(&backup).unwrap(), old_bytes);
    fs::remove_file(&primary).unwrap();
    assert_eq!(SaveManager::load_from_slot(dir, slot).unwrap(), old);
    SaveManager::delete_slot(dir, slot).unwrap();
    assert!(!backup.exists());
    assert!(SaveManager::latest_slot(dir).is_none());
    assert!(SaveManager::load_from_slot(dir, slot).is_err());
}

#[test]
fn failed_commit_or_invalid_state_keeps_the_live_save_byte_for_byte() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let slot = SaveSlotId::Quicksave;
    let old = snapshot(&RpgState::default());
    let primary = SaveManager::quicksave(dir, None, &old).unwrap();
    let backup = dir.join("quicksave.json.bak");
    let bytes = fs::read(&primary).unwrap();
    let mut next = old.clone();
    next.caps += 10;
    // Force the backup rename itself to fail, even when running as root.
    fs::create_dir(&backup).unwrap();
    assert!(SaveManager::quicksave(dir, None, &next).is_err());
    assert_eq!(fs::read(&primary).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2, "staging file leaked");
    fs::remove_dir(&backup).unwrap();
    SaveManager::quicksave(dir, Some(&primary), &next).unwrap();
    assert_eq!(
        fs::read(&backup).unwrap(),
        bytes,
        "duplicate explicit path rotated twice"
    );
    let live = fs::read(&primary).unwrap();
    next.pos[2] = f32::NAN;
    assert!(SaveManager::save_to_slot(dir, slot, &next).is_err());
    assert_eq!(fs::read(&primary).unwrap(), live);
    assert_eq!(fs::read(&backup).unwrap(), bytes);
    let future = old.to_json().replace("\"version\": 15", "\"version\": 16");
    fs::write(&primary, &future).unwrap();
    assert!(SaveManager::save_to_slot(dir, slot, &old).is_err());
    assert_eq!(fs::read_to_string(&primary).unwrap(), future);
    assert_eq!(fs::read(&backup).unwrap(), bytes);
}

#[test]
fn latest_uses_committed_time_and_skips_unreadable_files() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let sd = snapshot(&RpgState::default());
    let manual = SaveSlotId::Manual(6);
    let auto = SaveManager::save_to_slot(dir, SaveSlotId::Autosave, &sd).unwrap();
    let path = SaveManager::save_to_slot(dir, manual, &sd).unwrap();
    let epoch = UNIX_EPOCH + std::time::Duration::from_secs(sd.saved_at_unix);
    fs::File::open(&auto).unwrap().set_modified(epoch).unwrap();
    fs::File::open(&path)
        .unwrap()
        .set_modified(epoch + std::time::Duration::from_millis(500))
        .unwrap();
    assert_eq!(SaveManager::latest_slot(dir).unwrap().slot, manual);
    let mut untimed = sd.clone();
    untimed.saved_at_unix = 0;
    fs::write(&auto, untimed.to_json()).unwrap();
    fs::File::open(&auto)
        .unwrap()
        .set_modified(epoch + std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        SaveManager::latest_slot(dir).unwrap().slot,
        SaveSlotId::Autosave
    );
    for invalid in [
        "{}",
        "not json",
        r#"{"version":15,"cell_spec":"Cell"}"#,
        r#"{"version":999,"cell_spec":"Cell"}"#,
    ] {
        fs::write(&auto, invalid).unwrap();
        let (slots, latest) = SaveManager::scan_slots(dir);
        assert!(slots[0].is_unreadable());
        assert_eq!(slots[latest.unwrap()].slot, manual);
        assert!(SaveManager::load_from_slot(dir, SaveSlotId::Autosave).is_err());
        assert!(SaveManager::save_to_slot(dir, SaveSlotId::Autosave, &sd).is_err());
        assert_eq!(fs::read_to_string(&auto).unwrap(), invalid);
    }
    for n in [0, 7, u8::MAX] {
        let invalid = SaveSlotId::Manual(n);
        assert!(!invalid.is_manual_writable());
        assert!(SaveManager::save_to_slot(dir, invalid, &sd).is_err());
        assert!(SaveManager::load_from_slot(dir, invalid).is_err());
        assert!(SaveManager::delete_slot(dir, invalid).is_err());
    }
    assert_eq!(SaveManager::load_from_slot(dir, manual).unwrap(), sd);
    SaveManager::delete_slot(dir, manual).unwrap();
    assert!(SaveManager::latest_slot(dir).is_none());
    SaveManager::delete_slot(dir, SaveSlotId::Autosave).unwrap();
    assert!(SaveManager::list_slots(dir).iter().all(|s| !s.occupied));
}

#[test]
fn profiles_do_not_share_quicksaves_or_legacy_fallbacks() {
    let scratch = Scratch::new();
    let first = scratch.0.join("first");
    let second = scratch.0.join("second");
    let slot = SaveSlotId::Quicksave;
    let sd = snapshot(&RpgState::default());
    let copy = first.join("explicit.json");
    SaveManager::quicksave(&first, Some(&copy), &sd).unwrap();
    assert_eq!(SaveData::read_from_file(&copy).unwrap(), sd);
    assert_eq!(resolve_save_dir(Some(&second), Some(&copy)), second);
    assert_eq!(
        resolve_save_dir(None, Some(Path::new("save.json"))),
        Path::new(".")
    );
    assert_eq!(
        resolve_quick_load_path(Some(&second), None),
        second.join("save0.json")
    );
    assert!(SaveManager::latest_slot(&second).is_none());
    let mut other = sd.clone();
    other.caps = 450;
    let legacy = second.join("save0.json");
    other.write_to_file(&legacy).unwrap();
    let primary = SaveManager::slot_path(&second, slot);
    fs::write(&primary, b"{").unwrap();
    assert_eq!(SaveManager::load_from_slot(&second, slot).unwrap(), other);
    assert_eq!(SaveManager::latest_slot(&second).unwrap().caps, other.caps);
    assert_eq!(fs::read(&primary).unwrap(), b"{");
    SaveManager::delete_slot(&second, slot).unwrap();
    assert!(!legacy.exists());
    assert_eq!(SaveManager::load_from_slot(&first, slot).unwrap(), sd);
    assert!(SaveManager::latest_slot(&second).is_none());
}

fn advance(state: &mut RpgState, esm: &EsmIndex, cycle: u32, roll: u32, a: u32, b: u32) {
    state.advance_rng_epoch();
    state.add_item(esm, 15, 1 + roll % 13);
    state.add_item(esm, a, 1 + (roll >> 16) % 4);
    if roll & 1 != 0 {
        state.remove_item_up_to(a, 1);
    }
    state.set_item_condition(
        a,
        state.item_condition(a) - (roll % 37 + 1) as f32 * 0.000_13,
    );
    state.set_quest_stage(esm, b, (roll % 31) as u16);
    state.hp -= (roll % 7) as f32 * 0.000_17;
    state.game_hour = (state.game_hour + 0.000_037) % 24.0;
    state.total_game_hours += f64::from(1 + roll % 17) / 4096.0;
    state
        .cell_last_visited_hours
        .insert(a, state.total_game_hours);
    *state.script_locals.entry((a, 4)).or_default() += (roll % 10) as f32 * 0.000_003;
    state.globals.insert(b, state.random_percent_for(cycle));
    state.casino_standings.entry(a).or_default().net_winnings -= i64::from(roll);
    if cycle % 43 == 0 {
        let id = state.next_spawn_ref_id;
        state.next_spawn_ref_id += 1;
        assert!(state.spawned_refs.insert(id, b).is_none());
        state.actor_equipped.insert(id, vec![a, b]);
        state.script_ref_locals.insert((b, 9), id);
        state.script_ref_locals.insert((id, 3), a);
        state.dynamic_form_lists.entry(b).or_default().push(id);
    }
    let actor = state.next_spawn_ref_id - 1;
    state
        .faction_runtime
        .set_membership(actor, a, Some((roll % 9) as i8));
    state
        .faction_runtime
        .modifier_overrides
        .insert((a, b), roll as i32);
    state
        .ref_ownership_overrides
        .insert(actor, (roll & 2 != 0).then_some(a));
    state
        .actor_dispositions
        .insert(actor, (roll % 100) as i32 - 50);
    if roll & 4 != 0 {
        state.disabled_refs.insert(actor);
    } else {
        state.disabled_refs.remove(&actor);
    }
}

fn disk_cycles(cycles: u32) {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let esm = empty_esm();
    let mut seed = 0x18d1_5c5a_7e00_0001u64;
    // The control run never goes through the serializer or a load-order permutation.
    let mut control = RpgState::new_game(&esm);
    control.refresh_modifiers(&esm);
    control.courier_name = "Δ \"Test\"\n存档".into();
    control.rng_seed = seed;
    control.casino_standings.entry(A).or_default().net_winnings = -(1i64 << 54);
    let mut runtime = control.clone();
    let mut plugins = order();
    let mut prior = HashMap::new();
    let mut position = [0.0f32; 3];
    for cycle in 0..cycles {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let roll = (seed >> 32) as u32;
        let (a, b) = if cycle % 2 == 0 { (A, B) } else { (B, A) };
        advance(&mut control, &esm, cycle, roll, A, B);
        advance(&mut runtime, &esm, cycle, roll, a, b);
        let slot = SaveSlotId::ALL[cycle as usize % SaveSlotId::ALL.len()];
        position[cycle as usize % 3] += (roll as i32) as f32 * 1.0e-10;
        let mut sd = snapshot(&runtime).with_loaded_plugins(&plugins);
        sd.pos = position;
        sd.hour = runtime.game_hour;
        sd.play_time_secs += u64::from(cycle);
        sd.saved_at_unix += u64::from(cycle);
        let path = SaveManager::save_to_slot(dir, slot, &sd).unwrap();
        let loaded = SaveManager::load_from_slot(dir, slot).unwrap();
        assert_eq!(loaded, sd, "disk mismatch at cycle {cycle}");
        if cycle % 17 == 0 || cycle + 1 == cycles {
            assert_eq!(
                SaveManager::latest_slot(dir).unwrap().slot,
                slot,
                "cycle {cycle}"
            );
        }
        plugins.swap(1, 2);
        runtime = loaded
            .for_load_order(&plugins)
            .unwrap()
            .into_rpg_state(&esm);
        let actual = snapshot(&runtime)
            .with_loaded_plugins(&plugins)
            .for_load_order(&order())
            .unwrap();
        assert_eq!(actual, snapshot(&control), "runtime drift at cycle {cycle}");
        assert_eq!(
            runtime.game_hour, control.game_hour,
            "clock drift at cycle {cycle}"
        );
        assert_eq!(
            runtime.combat_rng_seed(),
            control.combat_rng_seed(),
            "RNG drift at cycle {cycle}"
        );
        // Lose the newest on-disk generation after loading it. Check the previous
        // generation exactly and keep playing from the already-restored live state.
        if cycle % 101 == 13 {
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(81)
                .unwrap();
            assert_eq!(
                SaveManager::load_from_slot(dir, slot).unwrap(),
                prior[&slot],
                "recovery at cycle {cycle}"
            );
            assert_ne!(SaveManager::latest_slot(dir).unwrap().slot, slot);
        }
        prior.insert(slot, sd);
    }
}

#[test]
fn seeded_save_load_smoke() {
    disk_cycles(24);
}

#[test]
#[ignore = "1000 synced disk commits, run explicitly with --ignored"]
fn seeded_save_load_1000_disk_cycles() {
    disk_cycles(1000);
}
