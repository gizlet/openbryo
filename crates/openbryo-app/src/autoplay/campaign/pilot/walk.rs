//! Retain the player's actual route around obstacles for a return trip. The
//! navigator still steers through each turn and checks collisions and doors.
use super::{dist, Vec3};

#[derive(Default)]
pub(super) struct Walk(Vec<Vec3>);

impl Walk {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn record(&mut self, foot: Vec3) {
        if self.0.last().is_some_and(|&p| p.sub(foot).length() < 18.) {
            return;
        }
        // Stacked floors can have identical XY. Only discard a loop that
        // came back to the same height as well as the same horizontal spot.
        if let Some(i) = self
            .0
            .iter()
            .rposition(|&p| dist(p, foot) < 18. && (p.z - foot.z).abs() < 16.)
        {
            self.0.truncate(i + 1);
        } else {
            self.0.push(foot);
        }
    }

    pub(super) fn take_near(&mut self, foot: Vec3, radius: f32) -> Option<Vec<Vec3>> {
        let last = *self.0.last()?;
        let distance = last.sub(foot).length();
        if !distance.is_finite() || distance >= radius {
            return None;
        }
        Some(std::mem::take(&mut self.0))
    }

    pub(super) fn take_at_landing(&mut self, foot: Vec3) -> Option<Vec<Vec3>> {
        let last = *self.0.last()?;
        if (foot.z - last.z).abs() > 32. {
            return None;
        }
        let mut points = self.take_near(foot, crate::DOOR_INTERACT_REACH)?;
        // A lift can deposit us closer to the doors than the spot where we
        // pressed A. Nav drops detour points over 120 units away, so split that gap.
        if dist(foot, last) > 96. {
            points.push(foot.add(last).scale(0.5));
        }
        Some(points)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suite_trail_discards_loops_on_the_same_floor_only() {
        let door = Vec3::new(100., 100., 0.);
        let turn = Vec3::new(100., 200., 0.);
        let top = Vec3::new(100., 200., 288.);
        let mut path = Walk::default();
        for p in [door, turn, Vec3::new(120., 240., 0.), turn, top, top] {
            path.record(p);
        }
        assert!(path.take_near(turn, 48.).is_none());
        assert_eq!(path.take_near(top, 48.).unwrap(), [door, turn, top]);
        assert!(path.take_near(top, 48.).is_none());
    }

    #[test]
    fn a_lift_return_rejoins_the_observed_approach_once_on_its_own_floor() {
        let mut path = Walk::default();
        let end = Vec3::new(30., 120., 0.);
        path.record(Vec3::new(42., 145., 0.));
        path.record(end);
        assert!(path.take_at_landing(Vec3::new(30., 120., 96.)).is_none());
        assert!(path.take_at_landing(Vec3::new(-400., 0., 0.)).is_none());
        let mut steps = path.take_at_landing(Vec3::ZERO).unwrap();
        let first = steps.pop().unwrap();
        assert!(first.length() < 96. && first.sub(end).length() < 96.);
        assert_eq!(steps.pop(), Some(end));
        assert!(path.take_at_landing(Vec3::ZERO).is_none());
    }
}
