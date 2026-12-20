//! Wall-clock intervals between completed world swaps. Simulation time is
//! intentionally capped (and may be synthetic during replay), so it cannot
//! measure the FPS a player actually sees.
use std::time::{Duration, Instant};

const WARM_UP: usize = 60;

#[derive(Default, Clone, Copy)]
pub(crate) struct FrameWork {
    pub input: Duration,
    pub door: Duration,
    pub streaming: Duration,
}

struct Peak {
    work: FrameWork,
    total: Duration,
    before_draw: Duration,
    draw: Duration,
    swap: Duration,
    sample: usize,
    input_frame: Option<u64>,
    cell: Option<u32>,
}

pub(crate) struct FrameMeter {
    last: Option<Instant>,
    window: Duration,
    frames: usize,
    warm_up: usize,
    limit: usize,
    samples: Vec<Duration>,
    peak: Option<Peak>,
    pub(crate) work: FrameWork,
    route: bool,
}

impl FrameMeter {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            last: None,
            window: Duration::ZERO,
            frames: 0,
            warm_up: WARM_UP,
            limit,
            samples: Vec::with_capacity(limit),
            peak: None,
            work: FrameWork::default(),
            route: false,
        }
    }

    pub(crate) fn for_route() -> Self {
        Self {
            route: true,
            ..Self::new(0)
        }
    }

    /// Exclude title/menu time from the first interval after reentering the world.
    pub(crate) fn reset_window(&mut self) {
        self.last = None;
        self.window = Duration::ZERO;
        self.frames = 0;
    }

    /// Keep timing detail only for the longest interval included in the sample.
    /// The pre-draw interval includes loading, input and simulation. Draw and
    /// swap times are CPU wall times, not GPU execution timestamps.
    pub(crate) fn measured_swap(
        &mut self,
        draw_start: Instant,
        swap_start: Instant,
        now: Instant,
        input_frame: Option<u64>,
        cell: Option<u32>,
    ) -> Option<f64> {
        let previous = self.last;
        let count = self.samples.len();
        let fps = self.presented(now);
        if let Some(last) = previous.filter(|_| self.samples.len() > count) {
            let total = now.duration_since(last);
            if self.peak.as_ref().is_none_or(|best| total > best.total) {
                self.peak = Some(Peak {
                    work: self.work,
                    total,
                    before_draw: draw_start.duration_since(last),
                    draw: swap_start.duration_since(draw_start),
                    swap: now.duration_since(swap_start),
                    sample: count + 1,
                    input_frame,
                    cell,
                });
            }
        }
        fps
    }

    pub(crate) fn presented(&mut self, now: Instant) -> Option<f64> {
        let last = self.last.replace(now)?;
        let delta = now.duration_since(last);
        if self.warm_up != 0 {
            self.warm_up -= 1;
        } else if self.samples.len() < self.limit || (self.route && self.samples.len() <= 1_000_000)
        {
            self.samples.push(delta);
        }
        self.frames += 1;
        self.window += delta;
        if self.window < Duration::from_secs(1) {
            return None;
        }
        let fps = self.frames as f64 / self.window.as_secs_f64();
        self.frames = 0;
        self.window = Duration::ZERO;
        Some(fps)
    }

    pub(crate) fn done(&self) -> bool {
        self.limit != 0 && self.samples.len() == self.limit
    }

    pub(crate) fn report(&mut self) -> Result<String, String> {
        if self.route {
            if self.samples.is_empty() || self.samples.len() > 1_000_000 {
                return Err("route frame count out of range".into());
            }
        } else if !self.done() {
            return Err(format!(
                "incomplete frame sample ({}/{})",
                self.samples.len(),
                self.limit
            ));
        }
        self.samples.sort_unstable();
        let seconds = self.samples.iter().sum::<Duration>().as_secs_f64();
        if seconds == 0.0 {
            return Err("empty frame interval".into());
        }
        let count = self.samples.len();
        let fps = count as f64 / seconds;
        let ms = |percent: usize| {
            self.samples[(count * percent).div_ceil(100) - 1].as_secs_f64() * 1000.0
        };
        let slow = self
            .samples
            .iter()
            .filter(|t| **t > Duration::from_millis(50))
            .count();
        let mut line = format!(
            "FRAME_SAMPLE frames={} warmup={WARM_UP} seconds={seconds:.3} fps={fps:.2} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2} max_ms={:.2} over_50ms={slow}",
            count, ms(50), ms(95), ms(99), ms(100),
        );
        if let Some(p) = &self.peak {
            let millis = |duration: Duration| duration.as_secs_f64() * 1000.0;
            line.push_str(&format!(
                " max_sample={} max_before_draw_ms={:.3} max_draw_ms={:.3} max_swap_ms={:.3}",
                p.sample,
                millis(p.before_draw),
                millis(p.draw),
                millis(p.swap),
            ));
            line.push_str(&format!(
                " max_driver_ms={:.3} max_door_ms={:.3} max_stream_ms={:.3}",
                millis(p.work.input),
                millis(p.work.door),
                millis(p.work.streaming),
            ));
            if let Some(frame) = p.input_frame {
                line.push_str(&format!(" max_input_frame={frame}"));
            }
            if let Some(cell) = p.cell {
                line.push_str(&format!(" max_cell_id={cell}"));
            }
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_long_stalls_and_excludes_warmup() {
        let mut meter = FrameMeter::new(100);
        let mut now = Instant::now();
        meter.presented(now);
        for _ in 0..WARM_UP {
            now += Duration::from_millis(20);
            meter.presented(now);
        }
        assert!(meter.report().is_err());
        for _ in 0..99 {
            now += Duration::from_millis(10);
            meter.presented(now);
        }
        assert!(!meter.done());
        meter.presented(now + Duration::from_millis(260));
        let report = meter.report().unwrap();
        assert!(report.contains("fps=80.00"));
        assert!(report.contains("p99_ms=10.00 max_ms=260.00 over_50ms=1"));
    }

    #[test]
    fn route_ends_only_when_the_driver_stops_and_keeps_loading_spikes() {
        let mut meter = FrameMeter::for_route();
        let start = Instant::now();
        assert!(meter.report().is_err());
        for i in 0..=WARM_UP + 3 {
            meter.presented(start + Duration::from_millis(i as u64 * 10));
        }
        assert!(!meter.done());
        meter.presented(start + Duration::from_millis(1000));
        let sample = meter.report().unwrap();
        assert!(sample.contains("frames=4 "));
        assert!(sample.contains("max_ms=370.00 over_50ms=1"));
    }

    #[test]
    fn peak_links_to_one_measured_swap_across_warmup_and_window_reset() {
        let mut meter = FrameMeter::for_route();
        let mut now = Instant::now();
        for n in 0..=WARM_UP {
            now += Duration::from_millis(400);
            meter.measured_swap(now, now, now, Some(n as u64), None);
        }
        let ms = Duration::from_millis;
        meter.measured_swap(now + ms(5), now + ms(7), now + ms(10), Some(61), None);
        meter.reset_window();
        now += ms(5000);
        meter.measured_swap(now, now, now, Some(400), None);
        meter.work = FrameWork {
            input: ms(3),
            door: ms(50),
            streaming: ms(8),
        };
        meter.measured_swap(
            now + ms(70),
            now + ms(90),
            now + ms(102),
            Some(401),
            Some(42),
        );
        meter.work = FrameWork::default();
        meter.measured_swap(now + ms(104), now + ms(107), now + ms(110), Some(402), None);
        let report = meter.report().unwrap();
        assert!(report.contains("frames=3 "));
        assert!(report.contains("max_ms=102.00 over_50ms=1 max_sample=2"));
        assert!(report.contains("max_before_draw_ms=70.000 max_draw_ms=20.000 max_swap_ms=12.000"));
        assert!(report.contains("max_driver_ms=3.000 max_door_ms=50.000 max_stream_ms=8.000"));
        assert!(report.contains("max_input_frame=401 max_cell_id=42"));
    }

    #[test]
    fn normal_hud_does_not_average_clamped_game_ticks_or_collect_samples() {
        let mut meter = FrameMeter::new(0);
        let start = Instant::now();
        assert_eq!(meter.presented(start), None);
        for i in 1..10 {
            assert_eq!(
                meter.presented(start + Duration::from_millis(100 * i)),
                None
            );
        }
        assert_eq!(meter.presented(start + Duration::from_secs(1)), Some(10.0));
        meter.reset_window();
        assert_eq!(meter.presented(start + Duration::from_secs(100)), None);
        assert_eq!(meter.samples.capacity(), 0);
        assert!(!meter.done());
    }
}
