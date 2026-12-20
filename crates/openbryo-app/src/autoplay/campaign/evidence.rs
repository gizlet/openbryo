//! The QA itinerary names quests. Only observations of *live* objectives count
//! towards the itinerary. A completed quest list or a credits screen is insufficient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Ncr,
    Legion,
    House,
    YesMan,
    Goodsprings,
    Powder,
}

pub(super) const ENDINGS: [Route; 4] = [Route::Ncr, Route::Legion, Route::House, Route::YesMan];

impl Route {
    pub(super) fn parse(name: &str) -> Result<Self, String> {
        match name {
            "ncr" => Ok(Self::Ncr),
            "legion" => Ok(Self::Legion),
            "house" => Ok(Self::House),
            "yesman" => Ok(Self::YesMan),
            "goodsprings" => Ok(Self::Goodsprings),
            "powder" => Ok(Self::Powder),
            _ => Err(format!("Unknown campaign {name}")),
        }
    }

    /// One concrete route per faction. VMQ02 belongs to Caesar. The NCR
    /// battle uses the controller quest itself.
    pub(super) fn quests(self) -> &'static [&'static str] {
        match self {
            Self::Ncr => &[
                "VMQ01",
                "VMQTops",
                "VMS23",
                "VMS29",
                "VMQ05",
                "vHDBattleController",
            ],
            Self::Legion => &["VMQ01", "VMQTops", "VMQ02", "VHDLegionBattle"],
            Self::House => &[
                "VMQ01",
                "VMQTops",
                "VMQHouse1",
                "VMQHouse2",
                "VMQHouse3",
                "VMQHouse4",
                "VMQHouse5",
                "VMQHouse6",
                "VMQHouse7",
                "VMQHouse8",
                "VHDHouseBattle",
            ],
            Self::YesMan => &[
                "VMQ01",
                "VMQTops",
                "VMQYesMan01",
                "VMQYesMan02",
                "VMQYesMan03",
                "VHDIndependentBattle",
            ],
            Self::Goodsprings => &["VMS16"],
            Self::Powder => &["VMS16b"],
        }
    }

    pub(super) fn finale(self) -> &'static str {
        self.quests().last().unwrap()
    }

    /// Ordered QOBJs for the chosen paths. Inner arrays express authored
    /// alternatives (e.g. the two resolutions of the Legion confrontation).
    pub(super) fn battle(self) -> &'static [&'static [i32]] {
        match self {
            Self::Ncr => &[&[10], &[45]],
            Self::Legion => &[&[10], &[20], &[40, 41]],
            Self::House => &[&[10], &[20], &[30], &[40], &[50], &[90]],
            Self::YesMan => &[&[10], &[20, 25], &[30], &[40], &[50], &[90]],
            Self::Goodsprings => &[&[10], &[50], &[60], &[65], &[70]],
            Self::Powder => &[&[10], &[60], &[70]],
        }
    }

    pub(super) fn local(self) -> bool {
        matches!(self, Self::Goodsprings | Self::Powder)
    }

    // VStoryState is written by the successful QUST result. Independent
    // outcomes differ according to what happened to the Securitron army.
    fn accepts_story(self, story: f32) -> bool {
        match self {
            Self::Ncr => story == 61.0,
            Self::Legion => story == 62.0,
            Self::House => story == 63.0,
            Self::YesMan => story == 64.0 || story == 65.0,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Narration {
    Faction(Route),
    Conclusion,
}

impl Narration {
    pub(super) fn topic(edid: &str) -> Option<Self> {
        match edid {
            "VEndingNCR" => Some(Self::Faction(Route::Ncr)),
            "VEndingCLCaesarAlive" | "VEndingCLCaesarDead" => Some(Self::Faction(Route::Legion)),
            "VEndingMrHouse" => Some(Self::Faction(Route::House)),
            "VEndingIndependent" => Some(Self::Faction(Route::YesMan)),
            "VEndingConclusion" => Some(Self::Conclusion),
            _ => None,
        }
    }
}

// The same pledge has four separate result branches. In particular Legion
// objective 22 targets Pearl too, but asks for the opposite outcome.
pub(super) fn boomer_assignment(edid: &str) -> Option<(i32, i32)> {
    match edid {
        "VMS23" => Some((10, 30)),
        "VMQHouse3" => Some((40, 45)),
        "VMQ02" => Some((20, 25)),
        "VMQYesMan02" => Some((20, 22)),
        _ => None,
    }
}

// The result of a pledge can coexist with the optional hostile objective.
// Only consider objectives actually displayed and uncompleted this frame.
pub(super) fn preferred_live(edid: &str, live: impl Iterator<Item = i32>) -> Option<i32> {
    let report = boomer_assignment(edid).map(|(_, index)| index);
    let mut first = None;
    for index in live {
        first.get_or_insert(index);
        if report.is_none() || report == Some(index) {
            return Some(index);
        }
    }
    first
}

#[derive(Clone, Copy, Default)]
struct Observations {
    first: Option<(i32, u64)>,
    current: Option<(i32, u64)>,
    pledge: Option<(i32, u64)>,
}

#[derive(Default)]
pub(super) struct Evidence {
    pub(super) chapter: bool,
    pub(super) index: usize,
    // One entry per position in the immutable quest itinerary. Several quests
    // can have active objectives before the previous quest has finished.
    objectives: Vec<Observations>,
    pub(super) battle: Vec<(i32, u64)>,
    pub(super) faction_slide: bool,
    pub(super) conclusion: bool,
    pub(super) done: bool,
}

#[derive(Default)]
pub(super) struct Sample {
    pub(super) active_objective: Option<i32>,
    pub(super) completed: bool,
    pub(super) completion_stage: bool,
    pub(super) stage: u16,
    pub(super) failed: bool,
}

impl Evidence {
    pub(super) fn checkpoint(&self, route: Route) -> &'static str {
        if !self.chapter {
            return "ch1";
        }
        if let Some(name) = route.quests().get(self.index) {
            return name;
        }
        if route.local() {
            return "Goodsprings outcome";
        }
        if !self.faction_slide {
            "VEnding faction narration"
        } else if !self.conclusion {
            "VEndingConclusion"
        } else {
            "Ending screen"
        }
    }

    pub(super) fn observed(&self, index: usize) -> Option<(i32, u64)> {
        self.objectives.get(index)?.current
    }

    pub(super) fn first_observed(&self, index: usize) -> Option<(i32, u64)> {
        self.objectives.get(index)?.first
    }

    pub(super) fn pledge(&self, index: usize) -> Option<(i32, u64)> {
        self.objectives.get(index)?.pledge
    }

    pub(super) fn record_live(&mut self, route: Route, index: usize, frame: u64, objective: i32) {
        let len = route.quests().len();
        // Battle evidence still begins only after every prerequisite quest.
        if !self.chapter
            || index < self.index
            || index >= len
            || (index + 1 == len && index != self.index)
        {
            return;
        }
        self.objectives.resize(len, Observations::default());
        let entry = &mut self.objectives[index];
        entry.first.get_or_insert((objective, frame));
        if entry.current.is_none_or(|(id, _)| id != objective) {
            entry.current = Some((objective, frame));
        }
        if boomer_assignment(route.quests()[index]).is_some_and(|(_, report)| report == objective) {
            entry.pledge.get_or_insert((objective, frame));
        }
    }

    pub(super) fn quest(&mut self, route: Route, frame: u64, sample: Sample) -> Result<(), String> {
        let current = self.checkpoint(route);
        if sample.failed {
            return Err(format!("{current} failed"));
        }
        if sample.completed {
            // Advance at most once per frame. The objective must have been
            // visible on an earlier frame while the quest was still live.
            if !self.chapter
                || !sample.completion_stage
                || self
                    .observed(self.index)
                    .is_none_or(|(_, first)| first >= frame)
            {
                return Err(format!(
                    "{current} completed without prior live objective or successful QSDT stage"
                ));
            }
            // House's successful alliance has a distinct stage from the
            // alternative resolution. A simultaneous 42 is no proof of 45.
            if current == "VMQHouse3"
                && sample.stage == 100
                && self
                    .pledge(self.index)
                    .is_none_or(|(id, at)| id != 45 || at >= frame)
            {
                return Err("VMQHouse3 stage 100 without earlier live pledge objective 45".into());
            }
            self.index += 1;
        } else if let Some(objective) = sample.active_objective {
            self.record_live(route, self.index, frame, objective);
        }
        Ok(())
    }

    pub(super) fn battle(
        &mut self,
        route: Route,
        frame: u64,
        visible: impl Fn(i32) -> bool,
        completed: bool,
    ) -> Result<(), String> {
        let Some((next, later)) = route.battle()[self.battle.len()..].split_first() else {
            return Ok(());
        };
        if completed
            || later
                .iter()
                .any(|choices| choices.iter().any(|&o| visible(o)))
        {
            return Err(format!("{} skipped live QOBJ {next:?}", route.finale()));
        }
        if let Some(&index) = next.iter().find(|&&o| visible(o)) {
            self.battle.push((index, frame));
            println!("[route] f={frame} {} QOBJ {index}", route.finale());
        }
        Ok(())
    }

    pub(super) fn ending(
        &mut self,
        route: Route,
        winners: &[Route],
        story: f32,
        started: bool,
        narration: Option<Narration>,
        screen: bool,
    ) -> Result<(), String> {
        let finished = self.index == route.quests().len();
        if winners.iter().any(|&winner| winner != route) || winners.len() > 1 {
            return Err(format!(
                "Expected {route:?}, observed finale(s) {winners:?}"
            ));
        }
        if !finished || !self.chapter {
            if !winners.is_empty() || started || narration.is_some() || screen {
                return Err(format!(
                    "Premature ending before {}",
                    self.checkpoint(route)
                ));
            }
            return Ok(());
        }
        if winners != [route] || !route.accepts_story(story) {
            return Err(format!(
                "{route:?} finale mismatch, quests={winners:?} VStoryState={story}"
            ));
        }
        if let Some(line) = narration {
            if !started {
                return Err("Narration outside the live VEnding slideshow".into());
            }
            match line {
                Narration::Faction(observed) if observed == route && !self.conclusion => {
                    self.faction_slide = true
                }
                Narration::Conclusion if self.faction_slide => self.conclusion = true,
                _ => {
                    return Err(format!(
                        "Unexpected {line:?} during {}",
                        self.checkpoint(route)
                    ))
                }
            }
        }
        if screen {
            if !self.conclusion || !started {
                return Err(format!("Ending screen before {}", self.checkpoint(route)));
            }
            self.done = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Small observations exercise the verifier only. No game state, save,
    // script or dialogue is constructed, and these tests never claim a run.
    fn objectives(route: Route) -> Evidence {
        let mut evidence = Evidence {
            chapter: true,
            ..Default::default()
        };
        for frame in (0..route.quests().len() as u64).map(|i| 2 * i + 1) {
            evidence
                .quest(
                    route,
                    frame,
                    Sample {
                        active_objective: Some(10),
                        ..Default::default()
                    },
                )
                .unwrap();
            evidence
                .quest(
                    route,
                    frame + 1,
                    Sample {
                        completed: true,
                        completion_stage: true,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        evidence
    }

    #[test]
    fn a_late_battle_objective_cannot_cover_a_skipped_one() {
        for route in ENDINGS
            .into_iter()
            .chain([Route::Goodsprings, Route::Powder])
        {
            let mut e = Evidence::default();
            let last = route.battle().last().unwrap()[0];
            assert!(e.battle(route, 1, |o| o == last, false).is_err());
            assert!(e.battle(route, 2, |_| false, true).is_err());
            for (i, choices) in route.battle().iter().enumerate() {
                let objective = *choices.last().unwrap();
                e.battle(route, i as u64 + 3, |o| o == objective, false)
                    .unwrap();
            }
            e.battle(route, 100, |_| false, true).unwrap();
            assert_eq!(e.battle.len(), route.battle().len());
        }
    }

    #[test]
    fn a_completed_list_or_stage_number_cannot_skip_history() {
        let mut e = Evidence::default();
        let complete = || Sample {
            completed: true,
            completion_stage: true,
            active_objective: Some(10),
            failed: false,
            stage: 100,
        };
        assert!(e.quest(Route::Ncr, 7, complete()).is_err());
        e.chapter = true;
        assert!(e.quest(Route::Ncr, 7, complete()).is_err());
        e.quest(
            Route::Ncr,
            4,
            Sample {
                active_objective: Some(10),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(e
            .quest(
                Route::Ncr,
                6,
                Sample {
                    completed: true,
                    ..Default::default()
                }
            )
            .is_err());
        assert!(e
            .quest(
                Route::Ncr,
                6,
                Sample {
                    failed: true,
                    ..complete()
                }
            )
            .is_err());
        assert_eq!(e.index, 0);
        e.quest(Route::Ncr, 7, complete()).unwrap();
        assert_eq!(e.checkpoint(Route::Ncr), "VMQTops");
        assert!(e.quest(Route::Ncr, 7, complete()).is_err());
        assert!(e
            .ending(Route::Ncr, &[Route::Ncr], 61., true, None, true)
            .is_err());
    }

    #[test]
    fn a_parallel_hostile_objective_cannot_prove_the_alliance() {
        let route = Route::House;
        let index = route
            .quests()
            .iter()
            .position(|&q| q == "VMQHouse3")
            .unwrap();
        let mut e = Evidence {
            chapter: true,
            index,
            ..Default::default()
        };
        let finish = || Sample {
            completed: true,
            completion_stage: true,
            stage: 100,
            ..Default::default()
        };
        e.record_live(route, index, 4, 40);
        e.record_live(route, index, 9, 42);
        assert_eq!(e.pledge(index), None);
        assert!(e.quest(route, 10, finish()).is_err());
        let live = preferred_live("VMQHouse3", [42, 45].into_iter()).unwrap();
        assert_eq!(live, 45);
        e.record_live(route, index, 11, live);
        assert!(e.quest(route, 11, finish()).is_err());
        e.record_live(route, index, 12, live);
        assert_eq!(e.first_observed(index), Some((40, 4)));
        assert_eq!(e.observed(index), Some((45, 11)));
        assert_eq!(e.pledge(index), Some((45, 11)));
        e.quest(route, 13, finish()).unwrap();
        assert_eq!(e.checkpoint(route), "VMQHouse4");
    }

    #[test]
    fn pledge_preference_never_creates_an_objective() {
        for (edid, other, report) in [
            ("VMQHouse3", 42, 45),
            ("VMQ02", 22, 25),
            ("VMQYesMan02", 28, 22),
            ("VMS23", 35, 30),
        ] {
            assert_eq!(preferred_live(edid, [].into_iter()), None);
            assert_eq!(preferred_live(edid, [other].into_iter()), Some(other));
            assert_eq!(
                preferred_live(edid, [other, report].into_iter()),
                Some(report)
            );
        }
        assert_eq!(preferred_live("VMQTops", [42, 45].into_iter()), Some(42));
    }

    #[test]
    fn concurrent_objectives_require_an_earlier_frame_for_that_same_quest() {
        let route = Route::House;
        let mut e = Evidence::default();
        let next = 3; // VMQHouse2 can start while VMQHouse1 is live.
        e.record_live(route, next, 1, 32);
        assert_eq!(e.observed(next), None);
        e.chapter = true;
        e.index = next - 1;
        e.record_live(route, next, 20, 32);
        e.record_live(route, route.quests().len() - 1, 21, 10);
        assert_eq!(e.observed(route.quests().len() - 1), None);
        let complete = || Sample {
            completed: true,
            completion_stage: true,
            ..Default::default()
        };
        assert!(e.quest(route, 21, complete()).is_err());
        e.record_live(route, next - 1, 22, 27);
        assert!(e.quest(route, 22, complete()).is_err());
        e.quest(route, 23, complete()).unwrap();
        assert_eq!(e.observed(e.index), Some((32, 20)));
        e.quest(route, 24, complete()).unwrap();
        assert_eq!(e.checkpoint(route), "VMQHouse3");
        assert!(e.quest(route, 25, complete()).is_err());
    }

    #[test]
    fn four_endings_require_the_matching_battle_narrator_and_screen_in_order() {
        for (route, story, dial) in [
            (Route::Ncr, 61., "VEndingNCR"),
            (Route::Legion, 62., "VEndingCLCaesarAlive"),
            (Route::Legion, 62., "VEndingCLCaesarDead"),
            (Route::House, 63., "VEndingMrHouse"),
            (Route::YesMan, 64., "VEndingIndependent"),
            (Route::YesMan, 65., "VEndingIndependent"),
        ] {
            let mut e = objectives(route);
            let other = ENDINGS.into_iter().find(|&r| r != route).unwrap();
            assert!(e.ending(route, &[], story, true, None, false).is_err());
            assert!(e.ending(route, &[other], story, true, None, false).is_err());
            assert!(e
                .ending(route, &[route, other], story, true, None, false)
                .is_err());
            assert!(e.ending(route, &[route], 0., true, None, false).is_err());
            assert!(e
                .ending(
                    route,
                    &[route],
                    story,
                    true,
                    Some(Narration::Faction(other)),
                    false
                )
                .is_err());
            assert!(e
                .ending(
                    route,
                    &[route],
                    story,
                    true,
                    Some(Narration::Conclusion),
                    false
                )
                .is_err());
            assert!(e
                .ending(route, &[route], story, false, Narration::topic(dial), false)
                .is_err());
            assert!(e.ending(route, &[route], story, true, None, true).is_err());
            e.ending(route, &[route], story, true, Narration::topic(dial), false)
                .unwrap();
            assert!(e.ending(route, &[route], story, true, None, true).is_err());
            e.ending(
                route,
                &[route],
                story,
                true,
                Narration::topic("VEndingConclusion"),
                false,
            )
            .unwrap();
            assert!(!e.done);
            e.ending(route, &[route], story, true, None, true).unwrap();
            assert!(e.done);
        }
        assert!(Narration::topic("VEndingNCRCF").is_none());
    }
}
