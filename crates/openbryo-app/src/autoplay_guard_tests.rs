//! Keep the chapter and campaign drivers honest even if someone later adds a
//! helper that makes its own mutable copy of the world. The real boundary is
//! `View`'s shared borrows. These are additional regression checks on sources.
use std::path::Path;

fn check_sources(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_sources(&path);
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let src = std::fs::read_to_string(&path).unwrap();
        let text = src
            .lines()
            .map(|line| line.split("//").next().unwrap())
            .collect::<String>();
        let compact: String = text.split_whitespace().collect();
        for forbidden in [
            "unsafe{",
            "unsafe fn",
            "include!",
            "cheats::",
            "god_mode=",
            "dispatch_menu_mode(",
            "set_quest_stage",
            "run_set_stage",
            "debug_run_quest_stage",
            "run_quest_stage",
            "complete_quest(",
            "set_quest_var",
            "set_tracked_quest",
            "script_locals.insert",
            "displayed_objectives.insert",
            "completed_objectives.insert",
            "dead_actors.insert",
            "dead_ref_bases.insert",
            "destroyed_refs.insert",
            "on_activate",
            "start_interactive",
            "DialogueSession::start",
            "choose_selected",
            "notify_mesg_button",
            "pop_force_greet",
            "pop_chargen_hook",
            "pop_pending_mesg",
            "execute_script",
            "ingest_external_report",
            "spawn_grounded",
            "sit_on(",
            "stand_up(",
            "load_door_destination",
            "load_cell_into_active",
            "load_scene",
            "player_teleport",
            "MoveInput",
            "fire_hitscan_shot",
            "on_destruction_damage",
            "on_bottle_shattered",
            "craft_selected",
            "add_item(",
            "apply_chargen",
            "apply_level_up",
            "player_furniture_ref_id=",
            "has_pipboy=",
            "char_created=",
            "equipped_weapon=",
            "foot_pos=",
            "&mutRpgState",
            "&mutActiveWorld",
            "&mutPlayerController",
            "&mutScriptDirector",
            "&mutAppOverlay",
            "&mutDialogueSession",
            "&mutActorRuntime",
            "&mutScene",
            "&mutEsmIndex",
        ] {
            let token = forbidden.replace(' ', "");
            let bad = if token.ends_with('=') {
                compact
                    .match_indices(&token)
                    .any(|(i, _)| !compact[i + token.len()..].starts_with('='))
            } else {
                compact.contains(&token)
            };
            assert!(
                !bad,
                "Forbidden autoplay shortcut {forbidden} in {}",
                path.display()
            );
        }
    }
}

#[test]
fn policies_are_observers_that_only_emit_input() {
    check_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/autoplay"));
    let src = include_str!("autoplay/mod.rs");
    let view = src
        .split_once("struct View<'a> {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    assert!(!view.contains("mut ") && !view.contains("Cell<"));
}

#[test]
fn frame_loop_has_a_single_pad_path() {
    let src = include_str!("main.rs");
    let body = src
        .split_once("while running {")
        .unwrap()
        .1
        .split_once("audio.shutdown(&window)")
        .unwrap()
        .0;
    for name in [
        "controller_button",
        "controller_axis",
        "controller_trigger",
        "key_down",
        "poll_event",
        "now_seconds",
    ] {
        assert!(
            !body.contains(&format!("window.{name}(")),
            "{name} bypasses the input adapter"
        );
        assert!(
            body.contains(&format!("input.{name}(")),
            "{name} missing from the gameplay path"
        );
    }
}
