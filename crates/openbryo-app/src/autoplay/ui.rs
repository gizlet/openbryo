use super::{InputFrame, View};
use crate::{
    AppOverlay, CharGenHookRequest, CharGenOverlayState, MainMenuAction, RuntimeDiagTracker, Skill,
};
use openbryo_gfx::sdl::*;
use openbryo_world::script::{scda_calls_function, FN_COMPLETE_QUEST, FN_FAIL_QUEST, FN_SET_STAGE};

#[derive(Default)]
pub(super) struct Menus {
    turns: usize,
}

fn select_row(current: usize, next: usize, on_target: i32) -> i32 {
    match current.cmp(&next) {
        std::cmp::Ordering::Less => CONTROLLER_BUTTON_DPAD_DOWN,
        std::cmp::Ordering::Greater => CONTROLLER_BUTTON_DPAD_UP,
        std::cmp::Ordering::Equal => on_target,
    }
}

fn chargen(cg: &CharGenOverlayState) -> i32 {
    match cg.hook_mode {
        Some(CharGenHookRequest::Special { .. }) => {
            // Make room first. Spending all points before decreasing an attribute
            // would leave the cursor stuck on an increase the menu disallows.
            let build = [6, 7, 6, 5, 7, 6, 3];
            if let Some(i) = (0..7).find(|&i| cg.special[i] > build[i]) {
                return select_row(cg.special_selected, i, CONTROLLER_BUTTON_DPAD_LEFT);
            }
            if cg.points_remaining() > 0 {
                if let Some(i) = (0..7)
                    .find(|&i| cg.special[i] < build[i])
                    .or_else(|| (0..7).find(|&i| cg.special[i] < 10))
                {
                    return select_row(cg.special_selected, i, CONTROLLER_BUTTON_DPAD_RIGHT);
                }
            }
            CONTROLLER_BUTTON_A
        }
        Some(CharGenHookRequest::TagSkills { .. }) => {
            let wanted = [
                Skill::Guns as usize,
                Skill::Medicine as usize,
                Skill::Speech as usize,
            ];
            let next = (0..13)
                .find(|i| cg.tag_skills[*i] && !wanted.contains(i))
                .or_else(|| wanted.into_iter().find(|&i| !cg.tag_skills[i]));
            next.map_or(CONTROLLER_BUTTON_X, |i| {
                select_row(cg.skill_selected, i, CONTROLLER_BUTTON_A)
            })
        }
        Some(CharGenHookRequest::Name | CharGenHookRequest::Race) => {
            if cg.name_preset_idx == 0 {
                CONTROLLER_BUTTON_A
            } else {
                CONTROLLER_BUTTON_DPAD_LEFT
            }
        }
        _ => CONTROLLER_BUTTON_X,
    }
}

impl Menus {
    pub fn select(&mut self, view: &View<'_>) -> Result<InputFrame, String> {
        let button = match view.overlay {
            AppOverlay::MainMenu(menu) => {
                if matches!(menu.current_action(), MainMenuAction::NewGame) {
                    CONTROLLER_BUTTON_A
                } else {
                    CONTROLLER_BUTTON_DPAD_DOWN
                }
            }
            AppOverlay::IntroVideo(_) | AppOverlay::IntroCinematic(_) => CONTROLLER_BUTTON_START,
            AppOverlay::CharGen(cg) => chargen(cg),
            AppOverlay::MessageBox(m) => {
                println!("[play] message {:?} {:?}", m.title, m.buttons);
                select_row(m.selected, 0, CONTROLLER_BUTTON_A)
            }
            AppOverlay::Dialogue(s) => {
                let next = s
                    .choices
                    .iter()
                    .position(|c| c.is_continue_followup)
                    .or_else(|| {
                        s.choices.iter().position(|c| {
                            let Some(info) =
                                c.info_idx.and_then(|i| view.esm.dialogue().infos.get(i))
                            else {
                                return false;
                            };
                            !c.is_barter_shortcut
                                && view.available_topic(s, c.dial_id)
                                && !s.visited_dials.contains(&c.dial_id)
                                && c.skill_check.as_ref().is_none_or(|k| k.passed)
                                && info.result_scripts.iter().chain(&info.end_scripts).any(
                                    |script| {
                                        (scda_calls_function(&script.bytecode, FN_SET_STAGE)
                                            || scda_calls_function(
                                                &script.bytecode,
                                                FN_COMPLETE_QUEST,
                                            ))
                                            && !scda_calls_function(&script.bytecode, FN_FAIL_QUEST)
                                            && script.refs.iter().any(|&id| {
                                                Some(id)
                                                    == view.rpg.effective_tracked_quest_id(view.esm)
                                                    || view.esm.quests.get(&id).is_some_and(|q| {
                                                        matches!(
                                                            q.edid.as_str(),
                                                            "VCG00" | "VCG01" | "VCG02"
                                                        )
                                                    })
                                            })
                                    },
                                )
                        })
                    })
                    .or_else(|| {
                        s.choices.iter().position(|c| {
                            !c.is_goodbye
                                && view.available_topic(s, c.dial_id)
                                && !c.is_barter_shortcut
                                && !s.visited_dials.contains(&c.dial_id)
                                && c.skill_check.as_ref().is_none_or(|k| k.passed)
                        })
                    })
                    .or_else(|| s.choices.iter().position(|c| c.is_goodbye))
                    .unwrap_or(0);
                let button = if s.current_page + 1 < s.current_pages.len() {
                    CONTROLLER_BUTTON_A
                } else {
                    select_row(s.selected, next, CONTROLLER_BUTTON_A)
                };
                if button == CONTROLLER_BUTTON_A {
                    self.turns += 1;
                    println!(
                        "[play] speaker={} info={:?} page={} choice={next} {:?}",
                        s.speaker_edid,
                        s.current_info_id,
                        s.current_page,
                        s.choices.iter().map(|c| &c.prompt).collect::<Vec<_>>()
                    );
                }
                button
            }
            AppOverlay::LevelUp(lu) if lu.step == 0 && lu.points_remaining > 0 => {
                let desired = (0..Skill::COUNT)
                    .map(|i| (Skill::Guns as usize + i) % Skill::COUNT)
                    .find(|&i| lu.base_skills[i] as u16 + (lu.added_skills[i] as u16) < 100)
                    .ok_or("No eligible level-up skill")?;
                select_row(lu.skill_selected, desired, CONTROLLER_BUTTON_DPAD_RIGHT)
            }
            AppOverlay::LevelUp(_) => CONTROLLER_BUTTON_A,
            AppOverlay::PipBoy(_) | AppOverlay::Pause(_) => CONTROLLER_BUTTON_B,
            other => {
                return Err(format!(
                    "Unhandled overlay {}",
                    RuntimeDiagTracker::overlay_tag(other)
                ))
            }
        };
        Ok(InputFrame::press(button))
    }
}
