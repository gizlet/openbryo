//! Evidence is accumulated from observed transitions only. These predicates
//! never select the next action and are also evaluated by the replay path.
use super::{nav::dist, tape::quote, InputFrame, View};
use crate::{
    AppOverlay, CharGenHookRequest as Hook, MainMenuAction, Vec3, CONTROLLER_BUTTON_A,
    CONTROLLER_BUTTON_START, CONTROLLER_BUTTON_X,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

const MILESTONES: [(&str, f64); 12] = [
    ("New Game", 60.0),
    ("Name and race", 120.0),
    ("Vigor Tester", 120.0),
    ("Seated assessment", 240.0),
    ("Tag skills and traits", 120.0),
    ("Farewell and Pip-Boy", 120.0),
    ("Clinic exit", 60.0),
    ("Saloon and Sunny", 300.0),
    ("Three target bottles", 240.0),
    ("Sunny at the springs", 300.0),
    ("Geckos", 300.0),
    ("VCG02 completed", 300.0),
];

#[derive(Default)]
pub(super) struct Progress {
    started: Option<Instant>,
    pub milestones: Vec<String>,
    since: f64,
    title: bool,
    new_game: bool,
    intro: bool,
    last_hook: Option<Hook>,
    hooks: BTreeSet<&'static str>,
    speaker: Option<String>,
    turns: BTreeMap<String, usize>,
    seated_test: bool,
    farewell: bool,
    exit: bool,
    exterior: bool,
    talked: bool,
    targets: BTreeSet<u32>,
    pub bottles: usize,
    pub geckos: usize,
    pub sunny_distance: f32,
    last_sunny: Option<Vec3>,
    last_pos: Option<Vec3>,
    pub distance: f32,
    shots: usize,
}

impl Progress {
    pub(super) fn evidence(&self) -> String {
        let turns = self
            .turns
            .iter()
            .map(|(s, n)| format!("{}:{n}", quote(s)))
            .collect::<Vec<_>>()
            .join(",");
        let hooks = self
            .hooks
            .iter()
            .map(|s| quote(s))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#""milestones":[{}],"hooks":[{hooks}],"dialogue_turns":{{{turns}}},"bottles":{},"geckos":{},"sunny_distance":{},"shots":{}"#,
            self.milestones.join(","),
            self.bottles,
            self.geckos,
            self.sunny_distance,
            self.shots
        )
    }
    pub(super) fn observe(
        &mut self,
        view: &View<'_>,
        pad: InputFrame,
        frame: u64,
        elapsed: f64,
    ) -> Result<bool, String> {
        let wall = self
            .started
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_millis();
        let Some(&(name, budget)) = MILESTONES.get(self.milestones.len()) else {
            return Ok(true);
        };
        if elapsed - self.since > budget {
            return Err(format!("Timeout M{} {name}", self.milestones.len()));
        }
        let accept = pad.held(CONTROLLER_BUTTON_A);
        if self.title && accept {
            self.new_game = true;
        }
        self.title = matches!(view.overlay,AppOverlay::MainMenu(menu) if matches!(menu.current_action(),MainMenuAction::NewGame));
        if matches!(
            view.overlay,
            AppOverlay::IntroCinematic(_) | AppOverlay::IntroVideo(_)
        ) {
            self.intro = true;
        }
        let Some(w) = view.world else {
            return Ok(false);
        };
        let p = &w.player;
        if let Some(last) = self.last_pos {
            let d = dist(p.foot_pos, last);
            if d < 64.0 {
                self.distance += d;
            }
        }
        self.last_pos = Some(p.foot_pos);
        if self.exterior != !w.scene.is_interior {
            self.exit |= accept && !w.scene.is_interior;
            self.exterior = !w.scene.is_interior;
        }
        let hook = match view.overlay {
            AppOverlay::CharGen(c) => c.hook_mode,
            _ => None,
        };
        if self.last_hook != hook && (accept || pad.held(CONTROLLER_BUTTON_X)) {
            if let Some(h) = self.last_hook {
                self.hooks.insert(match h {
                    Hook::Name => "Name",
                    Hook::Race => "Race",
                    Hook::Special { .. } => "Special",
                    Hook::TagSkills { .. } => "TagSkills",
                    Hook::Traits => "Traits",
                });
            }
        }
        self.last_hook = hook;
        if accept {
            if let Some(sp) = &self.speaker {
                *self.turns.entry(sp.clone()).or_default() += 1;
            }
        }
        self.speaker = if let AppOverlay::Dialogue(s) = view.overlay {
            if s.speaker_edid.eq_ignore_ascii_case("DocMitchell") {
                self.seated_test |= p.is_seated;
                self.farewell |= self.seated_test && !p.is_seated;
            }
            self.talked |= s.speaker_edid.eq_ignore_ascii_case("GSSunnySmiles")
                && w.current_cell.to_ascii_lowercase().contains("saloon");
            Some(s.speaker_edid.clone())
        } else {
            None
        };
        if let Some(q) = view.esm.find_quest_by_edid("VCG02") {
            if view.rpg.failed_quests.contains(&q.form_id) {
                return Err("VCG02 failed".into());
            }
        }
        if !w.scene.is_interior {
            self.targets
                .extend(w.scene.target_bottles.iter().map(|a| a.form_id));
            self.bottles = self
                .targets
                .iter()
                .filter(|id| view.rpg.destroyed_refs.contains(id))
                .count();
            if pad.rt > 0.35 {
                self.shots += 1;
            }
            if self.bottles >= 3 {
                self.geckos = view
                    .rpg
                    .dead_ref_bases
                    .values()
                    .filter(|id| {
                        view.esm
                            .creatures
                            .get(id)
                            .is_some_and(|c| c.edid.to_ascii_lowercase().contains("gecko"))
                    })
                    .count();
                if let Some((i, _)) = w
                    .scene
                    .actors
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.edid.eq_ignore_ascii_case("GSSunnySmiles"))
                {
                    let pos = w.runtimes[i].pos;
                    if let Some(prev) = self.last_sunny {
                        let d = dist(prev, pos);
                        if d < 64.0
                            && dist(p.foot_pos, pos) < 1200.0
                            && w.radiant
                                .actor_snapshot(i)
                                .is_some_and(|a| a.active_pack_id.is_some())
                        {
                            self.sunny_distance += d;
                        }
                    }
                    self.last_sunny = Some(pos);
                } else {
                    self.last_sunny = None;
                }
            }
        }
        let reached = match self.milestones.len() {
            0 => {
                self.new_game
                    && self.intro
                    && pad.held(CONTROLLER_BUTTON_START)
                    && crate::ScriptDirector::new_game_start_location(view.esm)
                        .is_some_and(|start| w.current_cell.eq_ignore_ascii_case(&start.cell_spec))
            }
            1 => {
                self.hooks.contains("Name")
                    && self.hooks.contains("Race")
                    && !view.wakeup
                    && !w.director.player_controls.movement_disabled
                    && view.stage("VCG01") > 0
            }
            2 => self.hooks.contains("Special"),
            3 => self.seated_test && self.speaker.is_none(),
            4 => {
                self.hooks.contains("TagSkills")
                    && self.hooks.contains("Traits")
                    && view.rpg.char_created
                    && !w.director.player_controls.movement_disabled
            }
            5 => {
                self.farewell
                    && self.speaker.is_none()
                    && view.rpg.has_pipboy
                    && !view.rpg.inventory.is_empty()
            }
            6 => self.exit && self.exterior,
            7 => self.talked && view.stage("VCG02") > 0,
            8 => self.bottles >= 3 && self.shots >= 3 && view.rpg.equipped_weapon.is_some(),
            9 => {
                self.sunny_distance >= 64.0
                    && w.scene.actors.iter().enumerate().any(|(i, a)| {
                        a.is_creature
                            && a.edid.to_ascii_lowercase().contains("gecko")
                            && dist(w.runtimes[i].pos, p.foot_pos) < 1600.0
                    })
            }
            10 => self.geckos >= 3,
            11 => view.quest_done("VCG02"),
            _ => false,
        };
        if reached {
            let id = self.milestones.len();
            println!("[milestone] M{id} {name} f={frame} t={elapsed:.2}");
            self.milestones.push(format!(
                r#"{{"id":"M{id}","name":{},"frame":{frame},"sim_t":{elapsed},"wall_ms":{wall}}}"#,
                quote(name)
            ));
            self.since = elapsed;
        }
        Ok(self.milestones.len() == MILESTONES.len())
    }
}
