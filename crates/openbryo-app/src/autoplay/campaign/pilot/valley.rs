//! Hidden Valley requires a very hard terminal after the first persuasion checks.
// All branches require Medicine and Speech first. Spend extra points only
// once the player has the relevant late-game assignment. The NCR route has
// its own training plan with Moore.
pub(super) fn train(edid: &str, recruiting: bool, active: impl Fn(i32) -> bool) -> bool {
    match edid {
        "VMQHouse3" => recruiting || active(45),
        "VMQHouse4" => active(50) || active(52),
        "VMQHouse5" => active(60),
        "VMQ02" => recruiting || active(70),
        "VMQYesMan02" => recruiting || active(100),
        _ => false,
    }
}

#[test]
fn bunker_training_does_not_change_earlier_skills() {
    for (quest, step) in [
        ("VMQ02", 10),
        ("VMQYesMan01", 50),
        ("VMQHouse1", 12),
        ("VMQ05", 50),
    ] {
        assert!(!train(quest, false, |i| i == step));
    }
    for (quest, step) in [
        ("VMQ02", 70),
        ("VMQYesMan02", 100),
        ("VMQHouse4", 50),
        ("VMQHouse5", 60),
    ] {
        assert!(train(quest, false, |i| i == step));
    }
    for q in ["VMQHouse3", "VMQ02", "VMQYesMan02"] {
        assert!(train(q, true, |_| false));
    }
}
