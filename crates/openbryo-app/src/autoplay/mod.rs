//! Fixed-step input testing. The driver only receives a shared view of the state
//! the player saw after the preceding frame and returns ordinary gamepad input.
mod combat;
mod goals;
pub mod input;
mod invariants;
mod nav;
mod ui;
use crate::{ActiveWorld, AppOverlay, CliArgs, EsmIndex, RpgState, RuntimeDiagTracker};
use input::{InputFrame, InputHub};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct Options {
    pub ch1: bool,
    pub seed: Option<u64>,
    pub step: Option<f64>,
    pub timeout: Option<f64>,
    pub present: u64,
    pub report: Option<PathBuf>,
}

pub(crate) fn prepare(args: &mut CliArgs) -> Result<(), String> {
    let opts = &args.autoplay;
    if !opts.ch1 {
        return Ok(());
    }
    if args.is_cli_only()
        || args.screenshot.is_some()
        || args.cheats
        || args.quick_start
        || args.no_intro
        || !args.walk_mode
        || args.cam_override.is_some()
        || args.aim_actor.is_some()
        || !args.cell.is_empty()
        || !args.world.is_empty()
        || args.weapon_override.is_some()
        || args.save_path.is_some()
    {
        return Err("autoplay requires unmodified New Game settings".into());
    }
    if opts.step.is_some_and(|s| !(0.0001..=0.05).contains(&s))
        || opts.timeout.is_some_and(|t| !t.is_finite() || t <= 0.0)
    {
        return Err("invalid fixed step (0.0001..=0.05) or timeout".into());
    }
    args.title_screen = true;
    args.enable_audio = false;
    let root = args.save_dir.take().unwrap_or_else(std::env::temp_dir);
    let dir = root.join(format!(
        "openbryo-{}-{}",
        std::process::id(),
        crate::now_unix_secs()
    ));
    std::fs::create_dir_all(&root)
        .and_then(|_| std::fs::create_dir(&dir))
        .map_err(|e| format!("isolating autoplay saves: {e}"))?;
    args.save_path = Some(dir.join("quick.json"));
    args.save_dir = Some(dir);
    Ok(())
}

pub(crate) struct View<'a> {
    pub world: Option<&'a ActiveWorld>,
    pub overlay: &'a AppOverlay,
    pub esm: &'a EsmIndex,
    pub rpg: &'a RpgState,
    pub wakeup: bool,
    pub dialogue_camera: bool,
}

impl View<'_> {
    fn stage(&self, edid: &str) -> u16 {
        self.esm
            .find_quest_by_edid(edid)
            .map_or(0, |q| self.rpg.quest_stage(q.form_id))
    }
    fn quest_done(&self, edid: &str) -> bool {
        self.rpg
            .quests
            .iter()
            .any(|q| q.edid.eq_ignore_ascii_case(edid) && q.completed)
    }
    fn snapshot(&self) -> String {
        let tag = RuntimeDiagTracker::overlay_tag(self.overlay);
        let Some(w) = self.world else {
            return tag;
        };
        let p = &w.player;
        let wp =
            self.rpg
                .resolve_quest_waypoint(self.esm, p.foot_pos, p.yaw_deg, &w.scene, &w.runtimes);
        format!("{} [{:.1},{:.1},{:.1}] yaw={:.1} pitch={:.1} seated={} {} quest={}/{}/{}/{} {:?} {:?} {} controls={:?} imad={:?} fg={:?} mesg={:?} subtitle={:?}",w.current_cell,p.foot_pos.x,p.foot_pos.y,p.foot_pos.z,p.yaw_deg,p.pitch_deg,p.is_seated,tag,self.stage("VCG00"),self.stage("VCG01"),self.stage("VCG02"),self.stage("VCG03"),wp.target_kind,wp.world_pos,wp.label,w.director.player_controls,w.director.imad_state.active_ids(),w.director.pending_force_greets,w.director.pending_mesg_queue,w.director.active_subtitle())
    }
}

#[derive(Default)]
pub(crate) struct Driver {
    frame: u64,
    ui: ui::Menus,
    nav: nav::Nav,
    combat: combat::Combat,
    watch: invariants::Watch,
    delay: f32,
    last_goal: Option<nav::Goal>,
    last_overlay: String,
    previous: InputFrame,
}

impl Driver {
    pub(crate) fn advance(
        &mut self,
        config: &Options,
        input: &mut InputHub,
        view: View<'_>,
    ) -> Result<bool, String> {
        let dt = config.step.unwrap_or(1.0 / 30.0);
        let elapsed = dt * self.frame as f64;
        let tag = RuntimeDiagTracker::overlay_tag(view.overlay);
        if tag != self.last_overlay || self.frame % 150 == 0 {
            self.last_overlay = tag;
            println!("[play] f={} t={elapsed:.2} {}", self.frame, view.snapshot());
        }
        if elapsed >= config.timeout.unwrap_or(2400.0) {
            return Err("Timeout".into());
        }
        self.watch.check(&view, self.previous, dt as f32)?;
        self.delay -= dt as f32;
        let next = if self.previous.buttons != 0 {
            InputFrame::default()
        } else if !matches!(view.overlay, AppOverlay::None) {
            self.ui.select(&view)?
        } else if view.wakeup {
            InputFrame::press(crate::CONTROLLER_BUTTON_A)
        } else if self.delay > 0.0 || view.dialogue_camera {
            InputFrame::default()
        } else if let Some(w) = view.world {
            let goal = goals::objective(&view);
            if goal != self.last_goal {
                println!("[goal] f={} {goal:?} {}", self.frame, view.snapshot());
                self.last_goal = goal;
            }
            if w.director.player_controls.movement_disabled {
                InputFrame::default()
            } else if w.player.is_seated {
                if view.rpg.char_created {
                    InputFrame::press(crate::CONTROLLER_BUTTON_A)
                } else {
                    InputFrame::default()
                }
            } else if let Some(goal) = goal {
                let pad = self.nav.approach(&view, goal, dt as f32)?;
                let pad = if matches!(goal, nav::Goal::Shoot(_)) {
                    self.combat.engage(&view, pad, dt as f32)?
                } else {
                    pad
                };
                if pad.held(crate::CONTROLLER_BUTTON_A) {
                    self.delay = 0.65;
                }
                pad
            } else {
                InputFrame::default()
            }
        } else {
            return Err("No active world or menu".into());
        };
        self.frame += 1;
        self.previous = next;
        input.set_frame(next);
        input.sim_time = Some(self.frame as f64 * dt);
        Ok(config.present > 0 && self.frame % config.present == 0)
    }
    pub(crate) fn fail(&self, reason: &str, view: View<'_>) -> i32 {
        eprintln!(
            "[autoplay] FAIL f={} {reason} {}",
            self.frame,
            view.snapshot()
        );
        if reason == "Timeout" {
            2
        } else {
            1
        }
    }
}
