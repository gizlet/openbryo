//! Navigation returns only stick deflections and buttons. A target is an index in
//! the current scene, re-resolved by the objective policy on each tick.
mod detour;
use super::{InputFrame, View};
use crate::{camera_from_player, compute_look_hit_filtered, LookHit, Vec3};
use openbryo_gfx::sdl::*;
use openbryo_world::{navmesh::NavMeshGraph, rpg::relative_bearing_deg};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Goal {
    Door(usize),
    Actor(usize),
    WorldItem(usize),
    Container(usize),
    Terminal(usize),
    SwingDoor(usize),
    Activator(usize),
    Furniture(usize),
    Reach(Vec3),
    Follow(usize),
    Shoot(Vec3),
}

impl Goal {
    fn matches(self, hit: LookHit) -> bool {
        match (self, hit) {
            (Self::Door(i), LookHit::Door(j))
            | (Self::WorldItem(i), LookHit::WorldItem(j))
            | (Self::Container(i), LookHit::Container(j))
            | (Self::Terminal(i), LookHit::Terminal(j))
            | (Self::SwingDoor(i), LookHit::SwingDoor(j))
            | (Self::Activator(i), LookHit::Activator(j))
            | (Self::Furniture(i), LookHit::Furniture(j)) => i == j,
            (Self::Actor(i), LookHit::Actor { index, dist }) => {
                i == index && dist <= crate::ACTOR_INTERACT_REACH
            }
            _ => false,
        }
    }
}

pub(super) fn dist(a: Vec3, b: Vec3) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// A scripted lift may have the same geometry and prompt as a room door.
/// Do not select a floor implicitly while walking past it toward another goal.
pub(super) fn can_open_on_path(esm: &crate::EsmIndex, base: u32, intended: bool) -> bool {
    use openbryo_world::script::{scda_calls_function, FN_MOVE_TO, FN_SHOW_MESSAGE};
    intended
        || esm
            .resolve_object_script(base)
            .and_then(|sid| esm.scripts.get(&sid))
            .is_none_or(|script| {
                !scda_calls_function(&script.bytecode, FN_SHOW_MESSAGE)
                    || !scda_calls_function(&script.bytecode, FN_MOVE_TO)
            })
}

// A door or actor on a balcony can have the same map position as the
// player below. Keep following the stair path until the floors agree.
fn within_floor(a: Vec3, b: Vec3, indoor: bool) -> bool {
    !indoor || (a.z - b.z).abs() < openbryo_world::physics::PLAYER_STAND_HEIGHT
}

fn waypoint_reached(foot: Vec3, point: Vec3, radius: f32, indoor: bool) -> bool {
    dist(foot, point) < radius && within_floor(foot, point, indoor)
}

fn stick(error: f32, speed: f32, dt: f32) -> f32 {
    let x = error / (speed * dt);
    if x.abs() < 0.08 {
        0.0
    } else {
        x.signum() * x.abs().clamp(0.16, 1.0)
    }
}

/// When an actor stands directly between the player and an XTEL door's center,
/// look for an unobstructed point on the door's frame (e.g. above the NPC's head
/// or near either jamb) that still yields `LookHit::Door(door_idx)` through the
/// real interaction ray. Returns the door center unchanged when unobstructed.
fn door_aim_point(view: &View<'_>, w: &crate::ActiveWorld, door_idx: usize) -> Vec3 {
    let p = &w.player;
    let s = &w.scene;
    let b = s.doors[door_idx].aabb;
    let center = b.center();
    let eye = p.eye_pos();
    let probe = |pt: Vec3| -> LookHit {
        let mut cam = camera_from_player(p, s, 70.0);
        cam.yaw_deg = p.yaw_deg + relative_bearing_deg(p.yaw_deg, eye, pt);
        cam.pitch_deg = (pt.z - eye.z)
            .atan2(dist(eye, pt))
            .to_degrees()
            .clamp(-85.0, 85.0);
        compute_look_hit_filtered(&cam, s, &w.runtimes, &view.rpg.picked_up_refs, |id| {
            !view.rpg.destroyed_refs.contains(&id) && view.rpg.is_ref_enabled(view.esm, id)
        })
    };
    if Goal::Door(door_idx).matches(probe(center)) {
        return center;
    }
    let ix = ((b.max.x - b.min.x) * 0.25).clamp(2.0, 12.0);
    let iy = ((b.max.y - b.min.y) * 0.25).clamp(2.0, 12.0);
    let iz = ((b.max.z - b.min.z) * 0.15).clamp(2.0, 10.0);
    let top = (b.max.z - iz).max(center.z);
    let hi = (b.max.z - iz * 2.5).max(center.z);
    let low = (b.min.z + iz * 2.0).min(center.z);
    let candidates = [
        Vec3::new(center.x, center.y, top),
        Vec3::new(center.x, center.y, hi),
        Vec3::new(b.min.x + ix, b.min.y + iy, top),
        Vec3::new(b.max.x - ix, b.max.y - iy, top),
        Vec3::new(b.min.x + ix, b.max.y - iy, top),
        Vec3::new(b.max.x - ix, b.min.y + iy, top),
        Vec3::new(b.min.x + ix, center.y, center.z),
        Vec3::new(b.max.x - ix, center.y, center.z),
        Vec3::new(center.x, b.min.y + iy, center.z),
        Vec3::new(center.x, b.max.y - iy, center.z),
        Vec3::new(center.x, center.y, low),
    ];
    for pt in candidates {
        if Goal::Door(door_idx).matches(probe(pt)) {
            return pt;
        }
    }
    center
}

pub(super) fn aim(
    frame: &mut InputFrame,
    w: &crate::ActiveWorld,
    target: Vec3,
    dt: f32,
) -> (f32, f32) {
    let p = &w.player;
    let eye = p.eye_pos();
    let yaw = relative_bearing_deg(p.yaw_deg, eye, target);
    let pitch = (target.z - eye.z).atan2(dist(eye, target)).to_degrees() - p.pitch_deg;
    frame.rx = stick(yaw, 130.0, dt);
    frame.ry = stick(-pitch, 100.0, dt);
    (yaw, pitch)
}

#[derive(Default)]
pub(super) struct Nav {
    graph: NavMeshGraph,
    id: Option<(Option<u32>, usize)>,
    path: Vec<Vec3>,
    index: usize,
    planned: Option<Vec3>,
    age: f32,
    anchor: Option<Vec3>,
    stationary: f32,
    tries: u32,
    last_block: Option<Vec3>,
    escape: f32,
    detours: bool,
    bypass: Vec<Vec3>,
    resume: Option<Vec3>,
    approach: detour::Approach,
    progress: detour::Progress,
    aim_wait: f32,
    pub repaths: u32,
    pub recoveries: u32,
    /// A closed swing door pressed on the way to another destination.
    pub(super) intermediate_door: Option<u32>,
}

impl Nav {
    pub(super) fn retrace(&mut self, path: Vec<Vec3>) {
        self.bypass = path;
        self.planned = None;
    }

    pub(super) fn enable_detours(&mut self) {
        self.detours = true;
    }

    pub(super) fn approach(
        &mut self,
        view: &View<'_>,
        goal: Goal,
        dt: f32,
    ) -> Result<InputFrame, String> {
        self.steer(view, goal, dt, true)
    }

    /// A surveyed bend is itself the next waypoint. Do not let a long NAVM
    /// edge skip it. The normal collision detours and stall guards still apply.
    pub(super) fn follow_bend(
        &mut self,
        view: &View<'_>,
        point: Vec3,
        dt: f32,
    ) -> Result<InputFrame, String> {
        self.steer(view, Goal::Reach(point), dt, false)
    }

    fn steer(
        &mut self,
        view: &View<'_>,
        goal: Goal,
        dt: f32,
        find_path: bool,
    ) -> Result<InputFrame, String> {
        self.intermediate_door = None;
        let w = view.world.ok_or("Missing world")?;
        let p = &w.player;
        let s = &w.scene;
        let foot = p.foot_pos;
        if self.detours {
            self.approach.observe(foot, s.is_interior);
        }
        let enemy = if let Goal::Shoot(pos) = goal {
            w.runtimes
                .iter()
                .find(|rt| rt.is_alive_active() && rt.world_aabb.center() == pos)
        } else {
            None
        };
        if enemy.is_none() {
            self.aim_wait = 0.0;
        }
        let (target, reach) = match goal {
            Goal::Door(i) => (s.doors[i].aabb.center(), crate::DOOR_INTERACT_REACH - 30.0),
            Goal::WorldItem(i) => (
                s.world_items[i].aabb.center(),
                crate::ITEM_INTERACT_REACH - 30.0,
            ),
            Goal::Container(i) => (
                s.containers[i].aabb.center(),
                crate::CONT_INTERACT_REACH - 30.0,
            ),
            Goal::Terminal(i) => (
                s.terminals[i].aabb.center(),
                crate::ACTIVATOR_INTERACT_REACH - 30.0,
            ),
            Goal::SwingDoor(i) => (
                s.swing_doors[i].aabb.center(),
                crate::DOOR_INTERACT_REACH - 30.0,
            ),
            Goal::Activator(i) => {
                let bounds = s.activators[i].aabb;
                let mut aim = bounds.center();
                if dist(bounds.min, bounds.max) > 180.0 {
                    aim.z = p.eye_pos().z.clamp(bounds.min.z, bounds.max.z);
                }
                (aim, crate::ACTIVATOR_INTERACT_REACH - 30.0)
            }
            Goal::Furniture(i) => (
                s.furniture[i].aabb.center(),
                crate::FURNITURE_INTERACT_REACH - 30.0,
            ),
            Goal::Actor(i) if self.detours && p.crouching && s.actors[i].is_creature => {
                // A large robot's actual Talk prompt may be in reach well
                // before its center. Only A on the exact LookHit can talk.
                let bounds = w.runtimes[i].world_aabb;
                let mut aim = bounds.center();
                aim.z = p.eye_pos().z.clamp(bounds.min.z, bounds.max.z);
                let radius = dist(bounds.min, bounds.max) * 0.5;
                (aim, crate::ACTOR_INTERACT_REACH + radius)
            }
            Goal::Actor(i) => (
                w.runtimes[i].world_aabb.center(),
                crate::ACTOR_INTERACT_REACH - 40.0,
            ),
            Goal::Reach(pos) => (pos, 22.0),
            Goal::Follow(i) => (w.runtimes[i].pos, 150.0),
            Goal::Shoot(pos) => {
                if let Some(rt) = enemy {
                    let a = rt.world_aabb;
                    let melee_only = view
                        .rpg
                        .equipped_weapon
                        .and_then(|id| view.esm.weapons.get(&id))
                        .is_some_and(|w| w.is_melee() && !w.is_explosive())
                        && !super::combat::has_ranged_ammo(view);
                    (
                        Vec3::new(pos.x, pos.y, pos.z + 0.12 * (a.max.z - a.min.z)),
                        if melee_only {
                            110.0
                        } else {
                            crate::ACTOR_AIM_REACH
                        },
                    )
                } else {
                    (pos, 400.0)
                }
            }
        };
        let mut pad = InputFrame::default();
        let distance = match goal {
            Goal::Activator(i) if dist(s.activators[i].aabb.min, s.activators[i].aabb.max) > 180.0 => {
                let b = s.activators[i].aabb;
                let dx = (foot.x - b.max.x).max(b.min.x - foot.x).max(0.0);
                let dy = (foot.y - b.max.y).max(b.min.y - foot.y).max(0.0);
                dx.hypot(dy)
            }
            _ => dist(foot, target),
        };
        let indoor = self.detours && s.is_interior;
        let base = match goal {
            Goal::Actor(i) | Goal::Follow(i) => w.runtimes[i].pos,
            Goal::Door(i) => s.doors[i].pos,
            Goal::SwingDoor(i) => s.swing_doors[i].pos,
            _ => foot,
        };
        let same_level = within_floor(foot, base, indoor);
        let mut close = distance <= reach && same_level;
        if close {
            let aim_target = match goal {
                Goal::Door(i) => door_aim_point(view, w, i),
                _ => target,
            };
            let (yaw, pitch) = aim(&mut pad, w, aim_target, dt);
            match goal {
                Goal::Reach(_) | Goal::Follow(_) => {
                    self.anchor = None;
                    return Ok(InputFrame::default());
                }
                Goal::Shoot(_) => {
                    let eye = p.eye_pos();
                    let delta = target.sub(eye);
                    let length = delta.length();
                    let dir = delta.normalize_or_z();
                    let clear = |dir: Vec3, range: f32| {
                        s.collider.raycast_distance(eye, dir, range).is_none()
                            && !w.runtimes.iter().any(|rt| {
                                rt.is_alive_active()
                                    && Some(rt.form_id) != enemy.map(|a| a.form_id)
                                    && rt
                                        .world_aabb
                                        .expanded(4.0)
                                        .intersects_ray(eye, dir, range)
                                        .is_some()
                            })
                    };
                    let center_range = enemy
                        .and_then(|rt| rt.world_aabb.intersects_ray(eye, dir, length))
                        .unwrap_or((length - 5.0).max(0.0));
                    if clear(dir, center_range) {
                        self.bypass.clear();
                        self.anchor = None;
                        pad.lt = 1.0;
                        let lined_up = if let Some(rt) = enemy {
                            let forward = camera_from_player(p, s, 70.0).forward();
                            rt.world_aabb
                                .intersects_ray(eye, forward, reach + 100.0)
                                .is_some_and(|range| clear(forward, range))
                        } else {
                            yaw.abs() < 0.5 && pitch.abs() < 0.5
                        };
                        if lined_up {
                            pad.rt = 1.0;
                            self.aim_wait = 0.0;
                        } else if self.detours && enemy.is_some() {
                            // At long range the minimum stick deflection can
                            // straddle the edge of cover. Shift the firing
                            // position instead of holding aim indefinitely.
                            self.aim_wait += dt;
                            if self.aim_wait > 0.65 {
                                let side = if (self.aim_wait as i32) % 3 == 0 {
                                    -1.0
                                } else {
                                    1.0
                                };
                                let angle = p.yaw_deg.to_radians();
                                let step = foot.add(
                                    Vec3::new(angle.cos(), -angle.sin(), 0.0).scale(side * 60.0),
                                );
                                if s.collider
                                    .ground_height_below(step.x, step.y, foot.z + 28.0, 74.0)
                                    .is_some()
                                {
                                    pad.lx = side;
                                }
                            }
                            if self.aim_wait > 6.0 {
                                return Err(format!(
                                    "No clear firing angle on {target:?} at {foot:?}"
                                ));
                            }
                        }
                        if enemy.is_some() && distance < 390.0 && yaw.abs() < 60.0 {
                            // Keep melee attackers in front and avoid backing off a ledge.
                            let yaw = p.yaw_deg.to_radians();
                            let probe = foot.sub(Vec3::new(yaw.sin(), yaw.cos(), 0.0).scale(45.0));
                            if s.collider
                                .ground_height_below(probe.x, probe.y, foot.z + 35.0, 95.0)
                                .is_some()
                            {
                                pad.ly = 0.8;
                            }
                        }
                        return Ok(pad);
                    }
                    close = distance < 225.0;
                }
                _ => {
                    if yaw.abs() > 3.0 || pitch.abs() > 3.0 {
                        return Ok(pad);
                    }
                    let cam = camera_from_player(p, s, 70.0);
                    let hit = compute_look_hit_filtered(
                        &cam,
                        s,
                        &w.runtimes,
                        &view.rpg.picked_up_refs,
                        |id| {
                            !view.rpg.destroyed_refs.contains(&id)
                                && view.rpg.is_ref_enabled(view.esm, id)
                        },
                    );
                    if goal.matches(hit) && !w.director.player_controls.activate_disabled {
                        self.anchor = None;
                        println!("[pad] A {goal:?} {hit:?} at {foot:?} range={distance:.1}");
                        return Ok(InputFrame::press(CONTROLLER_BUTTON_A));
                    }
                    close = distance < 60.0;
                }
            }
        }
        let id = (s.cell_form_id, s.navmeshes.len());
        if self.id != Some(id) {
            self.graph = NavMeshGraph::from_records(&s.navmeshes);
            self.id = Some(id);
            self.planned = None;
            self.anchor = None;
        }
        // Finish a local detour against a fresh path. Retaining the old first
        // waypoint takes the player straight back into the original obstacle.
        while self
            .bypass
            .last()
            .is_some_and(|&p| waypoint_reached(foot, p, 14.0, indoor))
        {
            self.bypass.pop();
            if self.bypass.is_empty() {
                self.planned = None;
            }
        }
        self.age += dt;
        let nav_goal = match goal {
            Goal::Actor(i) | Goal::Follow(i) => w.runtimes[i].pos,
            Goal::Door(i) => Vec3::new(target.x, target.y, s.doors[i].pos.z),
            Goal::SwingDoor(i) => Vec3::new(target.x, target.y, s.swing_doors[i].pos.z),
            _ => target,
        };
        if !find_path {
            self.path.clear();
            self.planned = None;
            self.index = 0;
        } else if self.age > 1.25
            || self
                .planned
                .is_none_or(|g| dist(g, nav_goal) > 48.0 || !within_floor(g, nav_goal, indoor))
        {
            self.path = self.graph.find_path(foot, nav_goal);
            self.index = if self.detours && !s.is_interior && self.recoveries > 0 {
                let previous = self
                    .resume
                    .filter(|_| self.planned.is_some_and(|g| dist(g, nav_goal) < 48.0));
                detour::rejoin(foot, &self.path, previous)
            } else {
                0
            };
            self.planned = Some(nav_goal);
            self.age = 0.0;
            self.repaths += 1;
            if self.repaths < 8 || self.tries > 0 {
                println!(
                    "[nav] {goal:?} from {foot:?} to {nav_goal:?} path[{}] {:?}",
                    self.path.len(),
                    &self.path[..self.path.len().min(6)]
                );
            }
        }
        while self.index < self.path.len()
            && waypoint_reached(foot, self.path[self.index], 35.0, indoor)
        {
            self.index += 1;
        }
        if (!self.detours && enemy.is_none())
            || self
                .bypass
                .last()
                .is_some_and(|&p| dist(foot, p) > 120.0 || !within_floor(foot, p, indoor))
        {
            self.bypass.clear();
        }
        self.resume = self.path.get(self.index).copied();
        let waypoint = if let Some(&next) = self.bypass.last() {
            next
        } else if distance < reach && same_level {
            target
        } else {
            self.path.get(self.index).copied().unwrap_or(target)
        };
        let yaw = relative_bearing_deg(p.yaw_deg, foot, waypoint);
        // NAVM paths pass through room doors and outdoor gates. Observe the
        // same prompt as the player and use A only on a closed, usable door.
        if self.detours && yaw.abs() < 22.0 && !w.director.player_controls.activate_disabled {
            let cam = camera_from_player(p, s, 70.0);
            if let LookHit::SwingDoor(i) =
                compute_look_hit_filtered(&cam, s, &w.runtimes, &view.rpg.picked_up_refs, |id| {
                    view.rpg.is_ref_enabled(view.esm, id)
                })
            {
                let door = &s.swing_doors[i];
                if !door.is_open
                    && can_open_on_path(view.esm, door.base_id, goal == Goal::SwingDoor(i))
                    && view
                        .rpg
                        .effective_lock(door.refr_form_id, door.lock)
                        .is_none_or(|lock| {
                            lock.key_form_id
                                .is_some_and(|id| view.rpg.item_count(id) > 0)
                        })
                {
                    self.anchor = None;
                    self.intermediate_door = Some(door.refr_form_id);
                    println!(
                        "[nav] A on closed door {:08X} before {goal:?}",
                        door.refr_form_id
                    );
                    return Ok(InputFrame::press(CONTROLLER_BUTTON_A));
                }
            }
        }
        pad.rx = stick(yaw, 130.0, dt);
        pad.ry = stick(p.pitch_deg, 100.0, dt);
        if yaw.abs() < 75.0 {
            let speed = if same_level {
                (distance / 55.0).clamp(0.28, 1.0)
            } else {
                1.0
            };
            pad.ly = if close {
                0.0
            } else {
                -speed * yaw.to_radians().cos()
            };
            pad.lx = if close {
                0.8
            } else {
                speed * yaw.to_radians().sin()
            };
        }
        if self.detours && distance > 1000.0 && self.progress.cycling(foot, dt) {
            return Err(format!(
                "NavLoop {goal:?} within 600u for 60s at {foot:?} next={waypoint:?}"
            ));
        }
        if self.anchor.is_none_or(|a| dist(foot, a) > 10.0) {
            self.anchor = Some(foot);
            self.stationary = 0.0;
            if self.last_block.is_some_and(|b| dist(foot, b) > 180.0) {
                self.tries = 0;
                self.last_block = None;
            }
        } else if pad.ly.abs() > 0.35
            || pad.lx.abs() > 0.35
            || (self.detours && pad.rx.abs() > 0.35)
        {
            self.stationary += dt;
        }
        if self.stationary > 1.5 || (self.detours && self.progress.stalled(foot, dt)) {
            self.stationary = 0.0;
            self.last_block = Some(foot);
            self.tries += 1;
            self.recoveries += 1;
            self.planned = None;
            println!(
                "[nav] stuck #{} goal={goal:?} at {foot:?} waypoint={waypoint:?}",
                self.tries
            );
            match self.tries {
                1 => pad.buttons = 1 << CONTROLLER_BUTTON_Y,
                // A blocked shot can be within weapon range but have no clear
                // sight line. Walk around the obstacle instead of pushing closer.
                2 | 3 if (self.detours || enemy.is_some()) && p.grounded => {
                    let dest = if self.tries == 2 && !indoor {
                        target
                    } else if self.tries == 2 {
                        self.path
                            .iter()
                            .copied()
                            .skip(self.index)
                            .find(|&p| dist(foot, p) > 120.0)
                            .unwrap_or(waypoint)
                    } else {
                        self.path
                            .iter()
                            .copied()
                            .skip(self.index)
                            .find(|&p| dist(foot, p) > 300.0)
                            .unwrap_or(target)
                    };
                    self.bypass = self.approach.reverse(foot);
                    if self.bypass.is_empty() {
                        let ignore_actor = match goal {
                            Goal::Actor(i) | Goal::Follow(i) => w.runtimes.get(i).map(|rt| rt.form_id),
                            _ => enemy.map(|rt| rt.form_id),
                        };
                        let blockers: Vec<Vec3> = w
                            .runtimes
                            .iter()
                            .filter(|rt| {
                                rt.is_alive_active()
                                    && Some(rt.form_id) != ignore_actor
                                    && dist(foot, rt.pos) < 760.0
                            })
                            .map(|rt| rt.pos)
                            .collect();
                        self.bypass = detour::around(&s.collider, &blockers, foot, dest);
                        if self.bypass.is_empty() && indoor && dist(dest, target) > 48.0 {
                            self.bypass = detour::around(&s.collider, &blockers, foot, target);
                        }
                    }
                    println!(
                        "[nav] collision detour {} steps towards {dest:?}",
                        self.bypass.len()
                    );
                    if self.bypass.is_empty() {
                        self.escape = 0.45;
                    }
                }
                2 | 3 => self.escape = 0.45,
                _ => return Err(format!("NavStuck {goal:?} at {foot:?} next={waypoint:?}")),
            }
        }
        if self.escape > 0.0 {
            self.escape -= dt;
            pad.lx = if self.tries == 2 { 1.0 } else { -1.0 };
            pad.ly = 0.0;
        }
        Ok(pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_stories_keep_the_stairs_in_the_walking_path() {
        let foot = Vec3::new(13.52, -2726., 448.);
        let edge = Vec3::new(13.35, -2740.26, 448.);
        let upstairs = Vec3::new(foot.x, foot.y, 768.);
        assert!(waypoint_reached(foot, edge, 35., true));
        assert!(!waypoint_reached(foot, upstairs, 35., true));
        assert!(!within_floor(foot, upstairs, true));
        assert!(!within_floor(upstairs, foot, true));
        assert!(within_floor(foot, edge.add(Vec3::Z.scale(28.)), true));
        // Outdoor landmarks use map distance, including the bridge bend.
        assert!(waypoint_reached(foot, upstairs, 35., false));
    }

    #[test]
    fn quest_objects_require_the_exact_crosshair_prompt() {
        for (goal, hit) in [
            (Goal::WorldItem(7), LookHit::WorldItem(7)),
            (Goal::Container(7), LookHit::Container(7)),
            (Goal::Terminal(7), LookHit::Terminal(7)),
            (Goal::SwingDoor(7), LookHit::SwingDoor(7)),
        ] {
            assert!(goal.matches(hit));
            assert!(!goal.matches(LookHit::None));
            assert!(!goal.matches(LookHit::Door(7)));
            assert!(!goal.matches(LookHit::Container(8)));
        }
    }

    #[test]
    fn only_the_visible_intended_index_is_accepted() {
        assert!(Goal::Door(2).matches(LookHit::Door(2)));
        assert!(!Goal::Door(2).matches(LookHit::Door(1)));
        assert!(!Goal::Door(2).matches(LookHit::Activator(2)));
        assert!(!Goal::Furniture(1).matches(LookHit::None));
        let actor = LookHit::Actor {
            index: 3,
            dist: 220.0,
        };
        assert!(Goal::Actor(3).matches(actor));
        assert!(!Goal::Follow(3).matches(actor));
        assert!(!Goal::Actor(3).matches(LookHit::Actor {
            index: 3,
            dist: 400.0
        }));
    }
    #[test]
    fn turns_respect_pad_limits_and_dead_zone() {
        let dt = 1.0 / 30.0;
        assert_eq!(stick(180.0, 130.0, dt), 1.0);
        assert_eq!(stick(-180.0, 130.0, dt), -1.0);
        assert!(stick(0.5, 130.0, dt) >= 0.15);
        assert_eq!(stick(0.01, 130.0, dt), 0.0);
    }
}
