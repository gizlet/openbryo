//! Real, opt-in New Game tests. Set OPENBRYO_DATA to the player's Data folder
//! and OPENBRYO_TEST_OUTPUT to a local results directory. Run with
//! `cargo test -p openbryo-app --test controller_campaign -- --ignored --test-threads=1`.
//! A failed or timed-out child fails its test and leaves the recording intact.
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

fn play(route: &str, finale: &str) {
    let data = PathBuf::from(env::var_os("OPENBRYO_DATA").expect("set OPENBRYO_DATA"));
    let output =
        PathBuf::from(env::var_os("OPENBRYO_TEST_OUTPUT").expect("set OPENBRYO_TEST_OUTPUT"))
            .join(format!("{route}-{}", std::process::id()));
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    fs::create_dir(&output).unwrap();
    let original = run(&data, &output, route, finale, false);
    let replay = run(&data, &output, route, finale, true);
    assert_eq!(
        campaign(&original),
        campaign(&replay),
        "{route} campaign evidence changed on replay"
    );
}

// Compare the complete ordered route receipt, including the dialogue, battle
// and ending frames. Wall-clock timings and path-planner counters differ.
fn campaign(json: &str) -> &str {
    json.split_once(r#""campaign":"#)
        .unwrap()
        .1
        .split_once(r#","mode":"#)
        .unwrap()
        .0
}

#[test]
fn replay_compares_all_campaign_frames_independently_of_mode() {
    let record = r#"{"campaign":{"complete":true,"quests":[{"frame":12}]},"mode":"autoplay"}"#;
    let replay = record.replace("autoplay", "replay");
    assert_eq!(campaign(record), campaign(&replay));
    assert_ne!(campaign(record), campaign(&replay.replace("12", "13")));
}

fn run(data: &Path, output: &Path, route: &str, finale: &str, replay: bool) -> String {
    let tape = output.join("input.obinput");
    let mut command = Command::new(env!("CARGO_BIN_EXE_openbryo"));
    let (mode, saves, report, log) = if replay {
        command.arg("--replay").arg(&tape);
        ("replay", "replay-saves", "replay.json", "replay.log")
    } else {
        command.args(["--autoplay", route, "--record"]).arg(&tape);
        ("autoplay", "saves", "report.json", "play.log")
    };
    let report = output.join(report);
    let log = output.join(log);
    let trace = File::create(&log).unwrap();
    let status = command
        .arg("--data")
        .arg(data)
        .args(["--bitmap-font", "--width", "640", "--height", "480"])
        .arg("--save-dir")
        .arg(output.join(saves))
        .arg("--autoplay-report")
        .arg(&report)
        .stdout(trace.try_clone().unwrap())
        .stderr(trace)
        .status()
        .expect("launch controller test");
    assert!(
        status.success(),
        "{route} {mode} exited {status}. See {}",
        log.display()
    );
    // The in-process evaluator checks the full ordered evidence and replay
    // checkpoints. Require the child's corresponding, freshly written receipt.
    let json = fs::read_to_string(&report).unwrap();
    for expected in [
        format!(r#""route":"{route}""#),
        format!(r#""mode":"{mode}""#),
        r#""pass":true"#.into(),
        r#""campaign":{"complete":true"#.into(),
        format!(r#""edid":"{finale}""#),
    ] {
        assert!(
            json.contains(&expected),
            "Missing {expected} in {}",
            report.display()
        );
    }
    json
}

macro_rules! controller_route {
    ($route:ident, $finale:literal) => {
        #[test]
        #[ignore = "requires user game data and an SDL graphics session"]
        fn $route() {
            play(stringify!($route), $finale);
        }
    };
}

controller_route!(ncr, "vHDBattleController");
controller_route!(legion, "VHDLegionBattle");
controller_route!(house, "VHDHouseBattle");
controller_route!(yesman, "VHDIndependentBattle");
controller_route!(goodsprings, "VMS16");
controller_route!(powder, "VMS16b");
