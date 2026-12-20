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

    /// One concrete route per faction. VMQ02 is Caesar's quest, not a shared
    /// prerequisite. The NCR's battle is the controller quest itself.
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

#[derive(Default)]
pub(super) struct Evidence {
    pub(super) chapter: bool,
    pub(super) index: usize,
    pub(super) objective: Option<i32>,
    pub(super) faction_slide: bool,
    pub(super) conclusion: bool,
    pub(super) done: bool,
}

#[derive(Default)]
pub(super) struct Sample {
    pub(super) active_objective: Option<i32>,
    pub(super) completed: bool,
    pub(super) completion_stage: bool,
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

    pub(super) fn quest(&mut self, route: Route, sample: Sample) -> Result<(), String> {
        let current = self.checkpoint(route);
        if sample.failed {
            return Err(format!("{current} failed"));
        }
        if sample.completed {
            // Advance at most once per frame. The objective must have been
            // visible on an earlier frame while the quest was still live.
            if !self.chapter || self.objective.is_none() || !sample.completion_stage {
                return Err(format!(
                    "{current} completed without prior live objective or successful QSDT stage"
                ));
            }
            self.index += 1;
            self.objective = None;
        } else if self.chapter {
            if let Some(objective) = sample.active_objective {
                self.objective = Some(objective);
            }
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
        for _ in route.quests() {
            evidence
                .quest(
                    route,
                    Sample {
                        active_objective: Some(10),
                        ..Default::default()
                    },
                )
                .unwrap();
            evidence
                .quest(
                    route,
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
    fn a_completed_list_or_stage_number_cannot_skip_history() {
        let mut e = Evidence::default();
        let complete = || Sample {
            completed: true,
            completion_stage: true,
            active_objective: Some(10),
            failed: false,
        };
        assert!(e.quest(Route::Ncr, complete()).is_err());
        e.chapter = true;
        assert!(e.quest(Route::Ncr, complete()).is_err());
        e.quest(
            Route::Ncr,
            Sample {
                active_objective: Some(10),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(e
            .quest(
                Route::Ncr,
                Sample {
                    completed: true,
                    ..Default::default()
                }
            )
            .is_err());
        assert!(e
            .quest(
                Route::Ncr,
                Sample {
                    failed: true,
                    ..complete()
                }
            )
            .is_err());
        assert_eq!(e.index, 0);
        e.quest(Route::Ncr, complete()).unwrap();
        assert_eq!(e.checkpoint(Route::Ncr), "VMQTops");
        assert!(e.quest(Route::Ncr, complete()).is_err());
        assert!(e
            .ending(Route::Ncr, &[Route::Ncr], 61., true, None, true)
            .is_err());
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
