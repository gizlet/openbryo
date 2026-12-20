//! The four commitment messages have identical button labels. Match the
//! full, localized faction warning before selecting its original second ITXT.
use super::{row, InputFrame, Route};
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

const WARNINGS: [(Route, u32); 4] = [
    (Route::Ncr, 0x0017_1dc1),
    (Route::Legion, 0x0017_1dc2),
    (Route::YesMan, 0x0017_1dc3),
    (Route::House, 0x0017_1dc4),
];

pub(super) fn prompt(
    esm: &crate::EsmIndex,
    route: Route,
    index: usize,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    for (faction, id) in WARNINGS {
        let Some(warning) = esm.messages.get(&id) else {
            continue;
        };
        if warning.cleaned_desc() != m.body || m.body.trim().is_empty() {
            continue;
        }
        // The final assignment's completion can be in the script that
        // handles this exact choice. Every earlier mission must be complete.
        if faction != route || index + 2 < route.quests().len() {
            return Err(format!(
                "Unexpected {faction:?} battle warning during {route:?} quest {index}"
            ));
        }
        let choice = m
            .button_indices
            .iter()
            .position(|&i| i == 1)
            .filter(|&i| {
                m.buttons.get(i).is_some_and(|text| {
                    !text.trim().is_empty() && Some(text) == warning.buttons.get(1)
                })
            })
            .ok_or_else(|| format!("No eligible battle confirmation on {id:08X}"))?;
        if choice == m.selected {
            println!("[route] {faction:?} battle warning {id:08X} ITXT=1");
        }
        return Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)));
    }
    Ok(None)
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let mut bodies = std::collections::BTreeSet::new();
    for (route, id) in WARNINGS {
        let warning = &esm.messages[&id];
        assert!(warning.is_message_box() && bodies.insert(warning.cleaned_desc()));
        assert!(warning.buttons.len() == 2 && warning.buttons.iter().all(|b| !b.trim().is_empty()));
        let scripts: &[u32] = match route {
            Route::Ncr => &[0x145ec2],
            Route::Legion => &[0x137622, 0x1543b8],
            Route::YesMan => &[0x15f047],
            Route::House => &[0x144484],
            _ => unreachable!(),
        };
        for owner in scripts {
            let script = &esm.scripts[owner];
            assert!(script.refs.contains(&id));
            assert!(super::scda_calls_function(
                &script.bytecode,
                openbryo_world::script::FN_SHOW_MESSAGE
            ));
        }
    }
}
