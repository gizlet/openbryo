//! Real, opt-in New Game tests. Set OPENBRYO_DATA to the player's Data folder
//! and OPENBRYO_TEST_OUTPUT to a local results directory. Run with
//! `cargo test -p openbryo-app --test controller_campaign -- --ignored --test-threads=1`.
//! A failed or timed-out child fails its test and leaves the recording intact.
use std::{
    env,
    fs::{self, File},
    path::PathBuf,
    process::Command,
};

fn play(route: &str, finale: &str) {
    let data = PathBuf::from(env::var_os("OPENBRYO_DATA").expect("set OPENBRYO_DATA"));
    let output =
        PathBuf::from(env::var_os("OPENBRYO_TEST_OUTPUT").expect("set OPENBRYO_TEST_OUTPUT"))
            .join(format!("{route}-{}", std::process::id()));
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    fs::create_dir(&output).unwrap();
    let report = output.join("report.json");
    let log = output.join("play.log");
    let trace = File::create(&log).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_openbryo"))
        .arg("--data")
        .arg(data)
        .args(["--autoplay", route])
        .args(["--bitmap-font", "--width", "640", "--height", "480"])
        .arg("--save-dir")
        .arg(output.join("saves"))
        .arg("--record")
        .arg(output.join("input.obinput"))
        .arg("--autoplay-report")
        .arg(&report)
        .stdout(trace.try_clone().unwrap())
        .stderr(trace)
        .status()
        .expect("launch controller test");
    assert!(
        status.success(),
        "{route} exited {status}. See {}",
        log.display()
    );
    // The in-process evaluator checks the full ordered evidence and replay
    // checkpoints. Require the child's corresponding, freshly written receipt.
    let json = fs::read_to_string(&report).unwrap();
    for expected in [
        format!(r#""route":"{route}""#),
        r#""mode":"autoplay""#.into(),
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
