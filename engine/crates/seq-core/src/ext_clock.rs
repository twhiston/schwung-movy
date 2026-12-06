//! External MIDI clock, the pure half (plans/2026-12-04-external-midi-clock.md).
//! A master on USB-A sends `F8` at 24 per quarter note plus Start / Continue /
//! Stop; movy-host forwards them and `engine/ext_clock.rs` applies them. What
//! is here is arithmetic on tick arrival times, so it is tested without an
//! engine.
//!
//! The playhead is a function of the master's tick COUNT, so it cannot drift.
//! Only two things are estimated: the interval used to place the three master
//! ticks between two `F8`s, and the tempo that is published (the screen, the
//! chains' `get_bpm`). They want opposite things, so they are two estimates.
//!
//! Nothing here sends clock. If movy ever does, on the same cable, it must not
//! be fed back in.

/// MIDI clock resolution; movy's master clock is `crate::PPQN` (96), 4x this.
pub const EXT_PPQN: u32 = 24;
/// Master ticks per external tick.
pub const SUB: u64 = (crate::PPQN / EXT_PPQN) as u64;
/// Arrival times kept: 96 intervals, one bar at 24 PPQN.
const RING: usize = 97;
/// Ticks behind the fast estimate: one beat.
const FAST: usize = EXT_PPQN as usize;
/// The fast estimate leaving the steady one by this much is a real tempo
/// change, not jitter (a block of rounding over one beat is under 1 %).
const JUMP: f64 = 0.03;
/// Published tempo moves only when the estimate leaves it by one part in this
/// many (0.14 %, 0.17 BPM at 120). Block rounding makes the estimate ripple in
/// proportion to the tempo, so the step is too.
const PUBLISH_RATIO: u32 = 700;

/// Settings → SYNC.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SyncMode {
    /// Every realtime byte is ignored.
    #[default]
    Off,
    /// The master owns transport and tempo.
    Midi,
}

/// What the next `F8` starts.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Arm {
    #[default]
    None,
    /// After Start: from the top.
    Top,
    /// After Continue: from where Stop left the playhead.
    Resume,
}

/// Arrival times of the last ticks, in audio frames, and the two estimates.
#[derive(Clone, Debug)]
pub struct Tempo {
    times: [u64; RING],
    head: usize,
    n: usize,
    /// Ticks the steady estimate looks back over; shrinks on a tempo jump.
    win: usize,
    published: u32,
}

impl Default for Tempo {
    fn default() -> Self {
        Tempo { times: [0; RING], head: 0, n: 0, win: 0, published: 0 }
    }
}

impl Tempo {
    /// The clock went away: what is known about its rate goes with it.
    pub fn clear(&mut self) {
        self.n = 0;
        self.win = 0;
    }

    /// `back` ticks before the newest (0 = newest).
    fn at(&self, back: usize) -> u64 {
        self.times[(self.head + RING - 1 - back) % RING]
    }

    pub fn tick(&mut self, frame: u64) {
        self.times[self.head] = frame;
        self.head = (self.head + 1) % RING;
        self.n = (self.n + 1).min(RING);
        self.win = (self.win + 1).min(self.n);
        if self.win > FAST + 1 {
            if let (Some(fast), Some(steady)) = (self.fast_interval(), self.slope(self.win)) {
                if (fast - steady).abs() > JUMP * steady {
                    self.win = FAST + 1;
                }
            }
        }
    }

    /// Frames per external tick over the last beat (or what there is of one).
    /// Follows a tempo change within a beat; used to place ticks between `F8`s.
    pub fn fast_interval(&self) -> Option<f64> {
        if self.n < 2 {
            return None;
        }
        let k = FAST.min(self.n - 1);
        let span = self.at(0).saturating_sub(self.at(k));
        (span > 0).then(|| span as f64 / k as f64)
    }

    /// Least-squares frames per tick over the newest `w` arrivals. A fit, not
    /// the two end points: each arrival is rounded to a block, and the fit
    /// averages that rounding out about ten times better.
    fn slope(&self, w: usize) -> Option<f64> {
        if w < 3 {
            return None;
        }
        let t0 = self.at(w - 1);
        let (mx, mut my) = ((w - 1) as f64 / 2.0, 0.0);
        for i in 0..w {
            my += (self.at(w - 1 - i) - t0) as f64;
        }
        my /= w as f64;
        let (mut sxy, mut sxx) = (0.0, 0.0);
        for i in 0..w {
            let (dx, dy) = (i as f64 - mx, (self.at(w - 1 - i) - t0) as f64 - my);
            sxy += dx * dy;
            sxx += dx * dx;
        }
        let s = sxy / sxx;
        (s > 0.0).then_some(s)
    }

    /// The tempo to publish as bpm x100, or None when there is nothing new to
    /// say: under a beat of evidence, or the estimate has not left the last
    /// published value. A master at 120.00 must never read 119 or 121.
    pub fn publish(&mut self, sample_rate: u32) -> Option<u32> {
        if self.win < FAST + 1 {
            return None;
        }
        let s = self.slope(self.win)?;
        let bpm = (60.0 * 100.0 * sample_rate as f64 / (s * EXT_PPQN as f64)).round() as u32;
        if bpm.abs_diff(self.published) <= self.published / PUBLISH_RATIO {
            return None;
        }
        self.published = bpm;
        Some(bpm)
    }
}

/// The follower's state. Runtime only, never saved.
#[derive(Clone, Debug, Default)]
pub struct ExtClock {
    pub mode: SyncMode,
    pub arm: Arm,
    /// An `F8` arrived in the last half second: there is a tempo to read.
    pub present: bool,
    /// The playhead is slaved to the tick count.
    pub following: bool,
    /// The clock went silent while following and movy plays on alone. If it
    /// returns before any Start or Stop, the follower locks back on.
    pub lost: bool,
    /// Just locked back on: `F8`s arriving faster than the master can send
    /// them are the backlog of the gap, already accounted for.
    pub absorb: bool,
    /// Stop left a position Continue may resume from.
    pub can_resume: bool,
    /// `F8`s since the anchor (the anchor itself is 0).
    pub ticks: u64,
    /// The master tick the anchor `F8` is.
    pub base: u64,
    /// Frame of the newest `F8`.
    pub last_frame: u64,
    /// How far past the last serviced master tick the playhead is, 0..1.
    pub frac: f64,
    pub tempo: Tempo,
}

impl ExtClock {
    /// Master ticks since the anchor at frame `now`, with `interval` frames
    /// per external tick. Between two `F8`s it runs on at that rate but stops
    /// short of the next one: the master tick an `F8` marks is serviced when
    /// the `F8` arrives, never before it.
    pub fn position(&self, now: u64, interval: f64) -> f64 {
        let run = if interval > 0.0 {
            now.saturating_sub(self.last_frame) as f64 / interval * SUB as f64
        } else {
            0.0
        };
        (self.ticks * SUB) as f64 + run.min(SUB as f64 - 1e-6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44100;
    const BLOCK: u64 = 128;

    /// Feed `n` ticks of a master at `bpm`, each seen at the next block
    /// boundary, and return every tempo that was published.
    fn feed(t: &mut Tempo, bpm: f64, n: usize, from: &mut f64) -> Vec<u32> {
        let step = RATE as f64 * 60.0 / (bpm * EXT_PPQN as f64);
        let mut out = Vec::new();
        for _ in 0..n {
            t.tick((*from / BLOCK as f64).ceil() as u64 * BLOCK);
            out.extend(t.publish(RATE));
            *from += step;
        }
        out
    }

    #[test]
    fn a_steady_master_publishes_one_steady_tempo() {
        for bpm in [60.0, 120.0, 133.3, 174.0, 300.0] {
            let (mut t, mut at) = (Tempo::default(), 1000.0);
            feed(&mut t, bpm, 192, &mut at); // two bars to settle
            let later = feed(&mut t, bpm, 24 * 64, &mut at);
            assert!(later.is_empty(), "{bpm}: republished {later:?} after settling");
            let got = t.published as f64 / 100.0;
            assert!((got - bpm).abs() < bpm * 0.002, "{bpm}: published {got}");
        }
    }

    #[test]
    fn nothing_is_published_on_less_than_a_beat() {
        let (mut t, mut at) = (Tempo::default(), 0.0);
        assert!(feed(&mut t, 120.0, 24, &mut at).is_empty());
        assert_eq!(feed(&mut t, 120.0, 1, &mut at).len(), 1, "the 25th tick closes a beat");
    }

    #[test]
    fn a_tempo_change_is_followed_within_two_beats() {
        let (mut t, mut at) = (Tempo::default(), 0.0);
        feed(&mut t, 100.0, 192, &mut at);
        feed(&mut t, 140.0, 48, &mut at);
        let got = t.published as f64 / 100.0;
        assert!((got - 140.0).abs() < 1.0, "published {got} two beats after the change");
    }

    #[test]
    fn the_fast_interval_needs_two_ticks_and_tracks_the_last_beat() {
        let (mut t, mut at) = (Tempo::default(), 0.0);
        assert!(t.fast_interval().is_none());
        feed(&mut t, 120.0, 1, &mut at);
        assert!(t.fast_interval().is_none());
        feed(&mut t, 120.0, 48, &mut at);
        let f = t.fast_interval().unwrap();
        assert!((f - 918.75).abs() < 6.0, "fast interval {f}");
        t.clear();
        assert!(t.fast_interval().is_none(), "a lost clock keeps no rate");
    }

    #[test]
    fn position_runs_between_ticks_but_stops_short_of_the_next() {
        let x = ExtClock { ticks: 10, last_frame: 5000, ..Default::default() };
        assert_eq!(x.position(5000, 920.0), 40.0);
        assert!((x.position(5460, 920.0) - 42.0).abs() < 1e-9, "half a tick on");
        let late = x.position(5000 + 3 * 920, 920.0);
        assert!(late < 44.0 && late > 43.99, "a late F8 holds the playhead: {late}");
        assert_eq!(x.position(6000, 0.0), 40.0, "no rate known: no running on");
    }
}
