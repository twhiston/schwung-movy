//! Engine-level external clock follow: the rules table of
//! plans/2026-12-04-external-midi-clock.md §4.3, then timing quality against a
//! synthetic master whose ticks are only ever seen at a block boundary.

use super::{Engine, OutEvent};
use crate::command::apply_batch;
use crate::ext_clock::SyncMode;

const RATE: u32 = 44100;
const FRAMES: u64 = 128;

/// A master clock and the movy it drives. Time is in audio frames. A byte the
/// master sends at time `t` reaches the engine at the first block boundary at
/// or after `t`, which is what the SPI mailbox does to it.
struct Rig {
    e: Engine,
    /// Start of the block about to run.
    frame: u64,
    /// When the master's next `F8` is due on its own grid.
    next: f64,
    /// When it is actually sent: `next`, off by this tick's jitter.
    arrive: f64,
    /// Frames between the master's ticks.
    interval: f64,
    clocking: bool,
    /// +- frames each tick is sent off its grid, on top of the rounding.
    jitter: f64,
    rng: u64,
    /// Bytes waiting for the next boundary, in order.
    pending: Vec<u8>,
    /// Every event, stamped with the start of the block that produced it.
    log: Vec<(u64, OutEvent)>,
    /// `F8`s the engine has been given.
    sent: u64,
}

fn interval_of(bpm: f64) -> f64 {
    RATE as f64 * 60.0 / (bpm * 24.0)
}

impl Rig {
    fn new(bpm: f64) -> Self {
        let mut e = Engine::new(RATE, 12000);
        e.set_sync_mode(SyncMode::Midi);
        Rig {
            e, frame: 0, next: 300.0, arrive: 300.0, interval: interval_of(bpm), clocking: true,
            jitter: 0.0, rng: 0x2545F4914F6CDD1D, pending: Vec::new(), log: Vec::new(), sent: 0,
        }
    }

    fn rand(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }

    /// The master sends `status` now; it arrives with the next block.
    fn send(&mut self, status: u8) {
        self.pending.push(status);
    }

    fn block(&mut self) {
        let mut out = Vec::new();
        for b in std::mem::take(&mut self.pending) {
            self.e.on_external_realtime(b, &mut out);
        }
        while self.clocking && self.arrive <= self.frame as f64 {
            self.e.on_external_realtime(0xF8, &mut out);
            self.sent += 1;
            let next = self.next + self.interval;
            self.due(next);
        }
        self.e.advance_block(FRAMES as u32, &mut out);
        let at = self.frame;
        self.log.extend(out.into_iter().map(|ev| (at, ev)));
        self.frame += FRAMES;
    }

    /// The master's next tick is due at `t`.
    fn due(&mut self, t: f64) {
        self.next = t;
        self.arrive = t + self.rand() * self.jitter;
    }

    fn run(&mut self, blocks: u64) {
        for _ in 0..blocks {
            self.block();
        }
    }

    /// Run until the engine has been given `n` more `F8`s.
    fn ticks(&mut self, n: u64) {
        let want = self.sent + n;
        while self.sent < want {
            self.block();
        }
    }

    /// Start, and the master time of the downbeat `F8` that follows it.
    fn start(&mut self) -> f64 {
        self.send(0xFA);
        self.next
    }

    fn count(&self, f: impl Fn(&OutEvent) -> bool) -> usize {
        self.log.iter().filter(|(_, ev)| f(ev)).count()
    }

    fn note_ons(&self) -> Vec<u64> {
        self.log.iter().filter(|(_, ev)| matches!(ev, OutEvent::NoteOn { .. })).map(|(t, _)| *t).collect()
    }
}

/// A note on every step of track 0's 16-step clip.
fn sixteenths(e: &mut Engine) {
    for s in 0..16 {
        e.tracks[0].active_mut().toggle_step(s, &[(60, 100)]);
    }
}

// ── the rules ───────────────────────────────────────────────────────────────

#[test]
fn off_ignores_every_byte() {
    let mut r = Rig::new(140.0);
    r.e.set_sync_mode(SyncMode::Off);
    r.start();
    r.ticks(96);
    assert!(!r.e.playing, "Start ignored");
    assert_eq!(r.e.clock.bpm_x100(), 12000, "tempo ignored");
    assert_eq!(r.e.ext_status(), 0);
    let mut out = Vec::new();
    apply_batch(&mut r.e, "play", &mut out);
    assert!(r.e.playing, "and Play is movy's own");
}

#[test]
fn start_plays_on_the_next_tick_and_not_before() {
    let mut r = Rig::new(120.0);
    sixteenths(&mut r.e);
    r.ticks(30);
    assert!(!r.e.playing, "a clock alone starts nothing");
    assert_eq!(r.e.ext_status(), 2, "but it is seen");
    // Start well before the next F8: 30 ms of nothing.
    r.clocking = false;
    r.send(0xFA);
    r.run(10);
    assert!(!r.e.playing && r.log.is_empty(), "nothing before the F8: {:?}", r.log);
    r.clocking = true;
    r.due(r.frame as f64);
    r.block();
    assert!(r.e.playing);
    assert_eq!(r.e.ext_status(), 1);
    assert_eq!(r.note_ons().len(), 1, "the downbeat sounds in the block its F8 arrives");
}

#[test]
fn stop_stops_and_continue_resumes_in_place() {
    let mut r = Rig::new(120.0);
    sixteenths(&mut r.e);
    r.start();
    r.ticks(40);
    r.send(0xFC);
    r.block();
    assert!(!r.e.playing, "Stop stops");
    let (at, pos) = (r.e.master_tick, r.e.tracks[0].pos_tick);
    r.ticks(24);
    assert!(!r.e.playing, "the clock running on does not restart it");
    assert_eq!(r.e.master_tick, at);
    r.send(0xFB);
    r.block();
    assert!(!r.e.playing, "Continue waits for its F8");
    r.ticks(1);
    assert!(r.e.playing);
    assert!(r.e.master_tick > at && r.e.master_tick <= at + 4, "from {at}, now {}", r.e.master_tick);
    assert!(r.e.tracks[0].pos_tick >= pos, "the clip went on from where it was");
}

#[test]
fn continue_is_a_start_after_song_position_zero_or_with_nothing_to_resume() {
    let mut r = Rig::new(120.0);
    r.ticks(4);
    r.send(0xFB);
    r.ticks(8);
    assert!(r.e.playing && r.e.master_tick <= 8 * 4 + 4, "never stopped by the master: from the top");
    r.send(0xFC);
    r.block();
    r.e.on_song_position(7);
    r.e.on_song_position(0);
    let at = r.e.master_tick;
    r.send(0xFB);
    r.ticks(2);
    assert!(r.e.playing && r.e.master_tick < at, "reset, then Continue: from the top");
}

#[test]
fn start_while_playing_restarts_from_the_top() {
    let mut r = Rig::new(120.0);
    r.e.tracks[0].active_mut().toggle_step(0, &[(60, 100)]);
    r.start();
    r.ticks(3); // the step-0 gate (24 master ticks) is still open
    r.log.clear();
    r.start();
    r.ticks(1);
    assert!(r.e.playing && r.e.master_tick <= 4);
    assert_eq!(r.count(|ev| matches!(ev, OutEvent::NoteOff { track: 0, pitch: 60 })), 1, "gate flushed");
    assert_eq!(r.note_ons().len(), 1, "step 0 again");
    let chain: Vec<_> = r.log.iter().filter(|(_, ev)| matches!(ev, OutEvent::Start | OutEvent::Stop)).collect();
    assert_eq!(chain.len(), 2, "the chains hear Stop then Start: {chain:?}");
}

#[test]
fn play_on_move_does_nothing_and_stop_silences_until_the_next_start() {
    let mut r = Rig::new(120.0);
    let mut out = Vec::new();
    apply_batch(&mut r.e, "play", &mut out);
    r.ticks(30);
    assert!(!r.e.playing, "Play is inert, with a clock running");
    r.e.launch_clip(0, 0);
    r.e.tracks[1].active_mut().ensure_exists();
    r.e.launch_clip(1, r.e.tracks[1].active_clip);
    assert!(!r.e.playing, "choosing a clip does not start it either");
    r.start();
    r.ticks(30);
    apply_batch(&mut r.e, "stop", &mut out);
    assert!(!r.e.playing, "Stop on Move stops movy");
    r.ticks(48);
    assert!(!r.e.playing, "and the master's clock does not bring it back");
    assert_eq!(r.e.ext_status(), 2);
    r.start();
    r.ticks(2);
    assert!(r.e.playing, "its next Start does");
}

#[test]
fn a_silent_clock_plays_on_alone_and_a_returning_one_locks_back() {
    let mut r = Rig::new(120.0);
    let t0 = r.start();
    r.ticks(96);
    r.clocking = false; // the cable falls out
    r.run(345); // 1 s
    assert!(r.e.playing, "not a Stop");
    assert_eq!(r.e.ext_status(), 0);
    let alone = r.e.master_tick;
    assert!(alone > 96 * 4 + 150, "the internal clock took over: {alone}");
    assert!((11900..=12100).contains(&r.e.clock.bpm_x100()), "at the master's tempo");
    // Back in, on the master's grid (which never stopped).
    r.clocking = true;
    let mut t = r.next;
    while t <= r.frame as f64 {
        t += r.interval;
    }
    r.due(t);
    r.ticks(48);
    assert_eq!(r.e.ext_status(), 1, "following again");
    // The last F8 given is the master's tick `idx`, counted from its downbeat
    // straight through the silence.
    let idx = ((r.next - t0) / r.interval).round() as u64 - 1;
    let want = idx * 4;
    assert!(r.e.master_tick >= want + 1 && r.e.master_tick <= want + 4,
            "back on the master's grid: {} for {want}", r.e.master_tick);
}

#[test]
fn ticks_held_up_and_delivered_in_a_burst_are_counted_once() {
    let mut r = Rig::new(120.0);
    let t0 = r.start();
    r.ticks(96);
    // 100 ms of nothing, then everything that was held up arrives at once.
    r.clocking = false;
    r.run(35);
    assert_eq!(r.e.ext_status(), 2, "let go, clock not yet called gone");
    r.clocking = true;
    r.ticks(24);
    assert_eq!(r.e.ext_status(), 1);
    let idx = ((r.next - t0) / r.interval).round() as u64 - 1;
    let want = idx * 4;
    assert!(r.e.master_tick >= want + 1 && r.e.master_tick <= want + 4,
            "neither behind nor ahead: {} for {want}", r.e.master_tick);
}

#[test]
fn the_chains_get_movys_clock_while_following() {
    let mut r = Rig::new(120.0);
    r.start();
    r.ticks(97);
    assert_eq!(r.count(|ev| matches!(ev, OutEvent::Start)), 1);
    let clocks = r.count(|ev| matches!(ev, OutEvent::Clock));
    assert!((96..=97).contains(&clocks), "one F8 out per F8 in: {clocks}");
    assert!(r.e.beat_position().is_some_and(|b| (3.9..4.1).contains(&b)), "{:?}", r.e.beat_position());
}

#[test]
fn a_freeze_pass_is_left_alone() {
    let mut r = Rig::new(140.0);
    r.e.tracks[0].active_mut().toggle_step(0, &[(60, 100)]);
    r.ticks(30); // tempo known before the pass
    let bpm = r.e.clock.bpm_x100();
    assert!(r.e.play_alone(0), "a freeze starts its own transport under SYNC");
    r.interval = interval_of(90.0);
    r.start();
    r.ticks(60);
    assert!(r.e.playing && r.e.ext_status() != 1, "Start did not grab it");
    assert_eq!(r.e.clock.bpm_x100(), bpm, "nor did the tempo move under it");
    r.send(0xFC);
    r.block();
    assert!(r.e.playing, "nor Stop end it");
    let mut out = Vec::new();
    r.e.stop(&mut out);
    r.start();
    r.ticks(4);
    assert!(r.e.playing && r.e.ext_status() == 1, "after the pass the master is heard again");
}

#[test]
fn rec_from_stopped_arms_and_records_from_the_masters_downbeat() {
    let mut r = Rig::new(120.0);
    r.ticks(4);
    r.e.toggle_record(0);
    assert!(!r.e.playing && r.e.counting_in() && !r.e.recording, "armed, not started");
    r.start();
    r.ticks(1);
    assert!(r.e.playing && r.e.recording, "recording on the first tick, no count-in bar");
    assert_eq!(r.count(|ev| matches!(ev, OutEvent::Click { .. })), 0);
}

#[test]
fn following_is_not_an_edit_and_the_tempo_is_the_masters() {
    let mut r = Rig::new(97.0);
    r.start();
    r.ticks(192);
    assert!(!r.e.dirty, "a master's tempo does not dirty the Set");
    let bpm = r.e.clock.bpm_x100();
    assert!((9690..=9710).contains(&bpm), "published {bpm}");
    let mut out = Vec::new();
    apply_batch(&mut r.e, "bpm 15000", &mut out);
    assert_eq!(r.e.clock.bpm_x100(), bpm, "the knob does not fight the master");
    r.e.set_sync_mode(SyncMode::Off);
    assert!(r.e.playing, "SYNC off mid-song plays on");
    let at = r.e.master_tick;
    r.run(345);
    assert!(r.e.master_tick > at + 100, "on movy's own clock");
    apply_batch(&mut r.e, "bpm 15000", &mut out);
    assert_eq!(r.e.clock.bpm_x100(), 15000, "and the knob is movy's again");
}

// ── timing ──────────────────────────────────────────────────────────────────

#[test]
fn no_tick_is_lost_or_doubled_in_ten_minutes() {
    for bpm in [60.0, 120.0, 174.0, 300.0] {
        let mut r = Rig::new(bpm);
        r.jitter = 44.0; // +-1 ms
        r.start();
        r.ticks(1); // the downbeat
        let from = r.sent;
        r.run(10 * 60 * RATE as u64 / FRAMES);
        let given = (r.sent - from) * 4;
        assert!(r.e.ext_status() == 1, "{bpm}: still following");
        assert!(r.e.master_tick >= given + 1 && r.e.master_tick <= given + 4,
                "{bpm}: {} master ticks for {given} from the master", r.e.master_tick);
    }
}

#[test]
fn notes_land_within_a_block_of_the_masters_grid() {
    for (bpm, jitter) in [(120.0, 0.0), (120.0, 44.0), (87.3, 44.0), (174.0, 44.0)] {
        let mut r = Rig::new(bpm);
        r.jitter = jitter;
        sixteenths(&mut r.e);
        // Between the grid's sixteenths, where only the interpolation reaches.
        r.e.tracks[1].active_mut().ensure_exists();
        for s in 0..16u16 {
            r.e.tracks[1].active_mut().add_note_raw(s, s as u32 * 24 + 14, 6, 72, 100);
        }
        r.e.tracks[1].playing_slot = Some(r.e.tracks[1].active_clip);
        r.ticks(48);
        let t0 = r.start();
        r.ticks(96 * 4);
        let step = r.interval * 6.0;
        let (mut worst_early, mut worst_late, mut sum, mut n) = (0.0f64, 0.0f64, 0.0, 0);
        for (at, ev) in &r.log {
            let OutEvent::NoteOn { track, .. } = ev else { continue };
            // Which sixteenth this is: the nearest one to where it sounded.
            let off = if *track == 1 { 14.0 / 24.0 * step } else { 0.0 };
            let k = ((*at as f64 - t0 - off) / step).round();
            let err = *at as f64 - (t0 + off + k * step);
            worst_early = worst_early.min(err);
            worst_late = worst_late.max(err);
            sum += err;
            n += 1;
        }
        assert!(n >= 120, "{bpm}: only {n} notes");
        // An F8 sent at t is first seen at the next block boundary, so "late by
        // up to a block" is the floor; the master's own jitter adds to both sides.
        let slack = jitter;
        assert!(worst_late <= 2.0 * FRAMES as f64 + slack, "{bpm}/{jitter}: {worst_late} frames late");
        assert!(worst_early >= -(FRAMES as f64) - slack, "{bpm}/{jitter}: {worst_early} frames early");
        if jitter == 0.0 {
            let mean = sum / n as f64;
            assert!((0.0..=FRAMES as f64).contains(&mean), "{bpm}: mean offset {mean} frames");
        }
    }
}

#[test]
fn a_steady_master_shows_one_steady_tempo() {
    let mut r = Rig::new(120.0);
    r.jitter = 44.0;
    r.start();
    r.ticks(192); // two bars
    let settled = r.e.clock.bpm_x100();
    assert!((11980..=12020).contains(&settled), "published {settled}");
    for _ in 0..60 * RATE as u64 / FRAMES {
        r.block();
        let now = r.e.clock.bpm_x100();
        assert_eq!((now + 50) / 100, 120, "the number on screen moved: {now}");
    }
}

#[test]
fn a_tempo_ramp_is_followed_without_a_stall_or_a_burst() {
    let mut r = Rig::new(100.0);
    r.start();
    r.ticks(96);
    let (mut bpm, mut stall, mut worst_stall, mut worst_burst) = (100.0, 0, 0, 0);
    let from = (r.sent, r.e.master_tick);
    while bpm < 140.0 {
        bpm += 40.0 * FRAMES as f64 / (2.0 * RATE as f64); // 100 -> 140 in 2 s
        r.interval = interval_of(bpm);
        let before = r.e.master_tick;
        r.block();
        let fired = r.e.master_tick - before;
        stall = if fired == 0 { stall + 1 } else { 0 };
        worst_stall = worst_stall.max(stall);
        worst_burst = worst_burst.max(fired);
    }
    assert!(worst_burst <= 4, "burst of {worst_burst} ticks in one block");
    assert!(worst_stall <= 4, "stalled for {worst_stall} blocks");
    let (ticks, moved) = ((r.sent - from.0) * 4, r.e.master_tick - from.1);
    assert!(moved + 4 >= ticks && moved <= ticks + 4, "{moved} ticks for the master's {ticks}");
    r.ticks(96);
    assert!((13900..=14100).contains(&r.e.clock.bpm_x100()), "tempo {}", r.e.clock.bpm_x100());
}

#[test]
fn tempos_outside_the_clocks_range_still_hold_the_playhead() {
    for (bpm, shown) in [(15.0, 2000), (320.0, 30000)] {
        let mut r = Rig::new(bpm);
        r.start();
        r.ticks(1); // the downbeat
        let from = r.sent;
        r.ticks(96);
        assert_eq!(r.e.ext_status(), 1, "{bpm}: not mistaken for a silent clock");
        let given = (r.sent - from) * 4;
        assert!(r.e.master_tick >= given + 1 && r.e.master_tick <= given + 4, "{bpm}: {}", r.e.master_tick);
        assert_eq!(r.e.clock.bpm_x100(), shown, "{bpm}: the published tempo clamps");
    }
}
