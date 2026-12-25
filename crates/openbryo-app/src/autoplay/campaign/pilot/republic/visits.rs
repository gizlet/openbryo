//! Roads between the three speakers in Oh My Papa. Use the wide southern
//! pass to approach the encampment from outside the quarry.
use super::{dist, landmark, near_landmark, Goal, Vec3, View, CANYON, JACK, MELISSA, PAPA, WEST_ROAD};

pub(super) const GOODSPRINGS: u32 = 0x000c_df51;
pub(super) const MEMORIAL: u32 = 0x0016_7d9a;
type Bend = (u32, f32, f32);

const LAB: &[Bend] = &[
    (CANYON, 2230., 3885.),
    (CANYON, 2550., 2957.),
    (CANYON, 3510., 1741.),
    (CANYON, 2582., 1229.),
    (CANYON, 726., 1133.),
    (CANYON, -1578., 1165.),
    (CANYON, -2474., 1805.),
    (CANYON, -2634., 1965.),
    (CANYON, -2698., 2093.),
    (CANYON, -2954., 5997.),
    (CANYON, -2954., 6413.),
    (CANYON, -3050., 8525.),
    (CANYON, -1962., 11309.),
];

const RIDGE: &[Bend] = &[
    (GOODSPRINGS, 624., -64.),
    (GOODSPRINGS, 2224., 192.),
    (GOODSPRINGS, 4432., 448.),
    (GOODSPRINGS, 6736., 2144.),
    (GOODSPRINGS, 8144., 2176.),
    (GOODSPRINGS, 10448., 2368.),
    (MEMORIAL, -9246., 2490.),
    (MEMORIAL, -9086., 2682.),
    (MEMORIAL, -6622., 3066.),
    (MEMORIAL, -4990., 4122.),
    (MEMORIAL, -958., 4634.),
    (MEMORIAL, 1266., 4362.),
    (MEMORIAL, 1762., 4858.),
    (MEMORIAL, 1922., 5402.),
    (MEMORIAL, 1922., 5930.),
    (MEMORIAL, 2194., 6074.),
    (MEMORIAL, 2354., 6202.),
    (MEMORIAL, 2530., 6522.),
    (MEMORIAL, 2466., 7178.),
    (MEMORIAL, 2162., 7434.),
    (MEMORIAL, 2002., 7418.),
    (MEMORIAL, 1618., 7802.),
    (MEMORIAL, 1538., 7818.),
    (MEMORIAL, 1506., 7850.),
    (MEMORIAL, 1490., 7882.),
    (MEMORIAL, 1458., 7930.),
    (MEMORIAL, 1474., 8538.),
];

#[derive(Default)]
pub(super) struct Visits {
    lab: usize,
    ridge: Option<usize>,
    ascent: Option<usize>,
}

impl Visits {
    pub(super) fn waypoint(
        &mut self,
        v: &View<'_>,
        step: i32,
        who: u32,
    ) -> Result<Option<(u32, Goal)>, String> {
        let w = v.world.ok_or("Missing Red Rock exterior")?;
        if w.scene.is_interior || w.world_edid != "WastelandNV" {
            return Ok(None);
        }
        let foot = w.player.foot_pos;
        let near = |id| near_landmark(v.esm, id, foot, 2200.);
        let (route, leg) = match (step, who) {
            (30, JACK) => (LAB, &mut self.lab),
            (40, MELISSA) if self.ridge.is_some() || near(GOODSPRINGS)? => {
                (RIDGE, self.ridge.get_or_insert(0))
            }
            (55, PAPA) if self.ascent.is_some() || near(CANYON)? => {
                let turn = WEST_ROAD
                    .iter()
                    .position(|&(id, dx, _)| id == CANYON && dx < 2000.)
                    .ok_or("Missing trail from Red Rock marker")?;
                (&WEST_ROAD[turn..], self.ascent.get_or_insert(0))
            }
            _ => return Ok(None),
        };
        while let Some(&(id, dx, dy)) = route.get(*leg) {
            let m = landmark(v.esm, id)?;
            let bend = Vec3::new(m.x + dx, m.y + dy, foot.z);
            if dist(foot, bend) > 26. {
                return Ok(Some((id, Goal::Reach(bend))));
            }
            println!("[route] VMS45 task={step} trail={} foot={foot:?}", *leg);
            *leg += 1;
        }
        Ok(None)
    }
}
