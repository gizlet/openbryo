//! Two adjacent terminals offer to stand down the vault defenses. Play the
//! Science word puzzle using only its displayed words and likeness history.
use super::{row, InputFrame, View};
use openbryo_formats::factions::{PLAYER_FACTION_ID, REACTION_ALLY, REACTION_FRIEND};
use openbryo_gfx::sdl::{CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B};
use openbryo_world::gameplay::{required_science_skill, word_likeness};
use openbryo_world::script::{scda_calls_function, FN_SET_ALLY};

// Placed terminal, TERM, and the faction addressed by the command.
const ALERTS: [(u32, u32, u32); 2] = [
    (0x12a3cd, 0x1252be, 0x12af30), // Protectrons
    (0x12af4d, 0x12af4e, 0x1349d4), // Turrets
];

fn friendly(v: &View<'_>, faction: u32) -> bool {
    matches!(
        v.rpg
            .faction_runtime
            .reaction(Some(v.esm), faction, PLAYER_FACTION_ID),
        REACTION_ALLY | REACTION_FRIEND
    )
}

pub(super) fn next(v: &View<'_>) -> Option<u32> {
    let w = v.world?;
    ALERTS.iter().find_map(|&(rid, base, faction)| {
        let page = v.esm.terminals.get(&base)?;
        (!friendly(v, faction)
            && v.rpg.skill(crate::Skill::Science) >= required_science_skill(page.difficulty)
            && w.scene
                .terminals
                .iter()
                .any(|t| t.form_id == rid && t.base_id == base)
            && v.rpg.is_ref_enabled(v.esm, rid))
        .then_some(rid)
    })
}

// Prefer a word that splits the remaining possibilities into small groups
// for each possible likeness score. Break ties in the displayed order.
fn puzzle_row(words: &[String], tried: &[bool], clues: &[(String, usize, usize)]) -> Option<usize> {
    let possible: Vec<_> = words
        .iter()
        .enumerate()
        .filter(|(i, w)| {
            tried.get(*i) == Some(&false)
                && clues.iter().all(|(previous, matching, len)| {
                    w.len() == *len && word_likeness(w, previous) == *matching
                })
        })
        .collect();
    possible
        .iter()
        .min_by_key(|&&(i, w)| {
            let mut groups = vec![0_usize; w.len() + 1];
            for &(_, other) in &possible {
                groups[word_likeness(w, other)] += 1;
            }
            (
                groups.iter().copied().max(),
                groups.iter().map(|n| n * n).sum::<usize>(),
                i,
            )
        })
        .map(|&(i, _)| i)
}

fn stand_down(command: &openbryo_formats::esm::TerminalMenuItem, faction: u32) -> bool {
    command.result_refs.contains(&faction)
        && command.result_refs.contains(&PLAYER_FACTION_ID)
        && scda_calls_function(&command.result_script, FN_SET_ALLY)
}

pub(in super::super) fn play_words(
    term: &crate::TerminalHackSession,
) -> Result<InputFrame, String> {
    let rid = term.terminal_ref_id;
    // Only the HUD projection is passed to the puzzle policy. Language
    // affects the instructions but not the words, clues or selected row.
    let ui = crate::build_terminal_ui(term, crate::UiLang::En);
    if ui.locked_out || ui.player_science < ui.required_science {
        return Err(format!(
            "Terminal {rid:08X} unavailable, Science {}/{} attempts={}",
            ui.player_science, ui.required_science, ui.attempts_left
        ));
    }
    let slot = puzzle_row(&ui.words, &ui.tried, &ui.history)
        .ok_or("No displayed word matches the likeness clues")?;
    if slot == ui.selected {
        println!(
            "[route] terminal={rid:08X} word row={slot} remaining={}",
            ui.attempts_left
        );
    }
    Ok(row(ui.selected, slot, CONTROLLER_BUTTON_A))
}

pub(super) fn controls(
    v: &View<'_>,
    rid: u32,
    term: &crate::TerminalHackSession,
) -> Result<Option<InputFrame>, String> {
    let Some(&(_, base, faction)) = ALERTS
        .iter()
        .find(|&&(id, _, _)| id == rid && id == term.terminal_ref_id)
    else {
        return Ok(None);
    };
    if !term.unlocked {
        return play_words(term).map(Some);
    }
    if friendly(v, faction) {
        return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
    }
    let command = v
        .esm
        .terminals
        .get(&base)
        .filter(|_| term.menu_id == base)
        .and_then(|page| {
            term.entry_indices
                .iter()
                .position(|&i| page.items.get(i).is_some_and(|m| stand_down(m, faction)))
        })
        .ok_or_else(|| format!("No visible stand-down command at {rid:08X}"))?;
    if command == term.selected_entry {
        println!("[route] vault terminal={rid:08X} stand down faction={faction:08X} row={command}");
    }
    Ok(Some(row(term.selected_entry, command, CONTROLLER_BUTTON_A)))
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for (_, base, faction) in ALERTS {
        assert!(esm.terminals[&base]
            .items
            .iter()
            .any(|m| stand_down(m, faction)));
    }
}

#[test]
fn matches_only_visible_untried_words_consistent_with_every_clue() {
    let words = ["LAKE", "MAKE", "MASK", "MATE"].map(String::from);
    let clues = [("LAKE".into(), 2, 4), ("MAKE".into(), 3, 4)];
    assert_eq!(
        puzzle_row(&words, &[true, true, false, false], &clues),
        Some(3)
    );
    assert_eq!(puzzle_row(&words, &[true, true, false, true], &clues), None);
    assert_eq!(puzzle_row(&words, &[], &[]), None);
}
