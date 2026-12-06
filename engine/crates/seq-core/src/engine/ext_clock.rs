//! Following an external MIDI clock (ext_clock.rs has the arithmetic,
//! plans/2026-12-04-external-midi-clock.md the rules).
//!
//! With Settings → SYNC on MIDI the master owns the transport: Start and
//! Continue arm, and the next `F8` plays; Stop stops. Play on Move does
//! nothing; Stop on Move silences movy until the master's next Start. While
//! following, `advance_block` takes its ticks from here and not from the
//! internal clock, but everything downstream of a tick is the same code.
//!
//! Link with peers wins (link_follow.rs), and a freeze's silent pass
//! (`play_alone_slot`) is left alone: both ignore every byte.

use super::{Engine, OutEvent};
use crate::ext_clock::{Arm, SyncMode, EXT_PPQN, SUB};

/// A playhead this far behind the master catches up at most this fast.
const MAX_TICKS_PER_BLOCK: u64 = crate::PPQN as u64;
/// External ticks of silence before a following movy stops waiting and plays
/// on alone. Late is normal (a block of rounding, a millisecond of USB); this
/// late is gone.
const LET_GO_TICKS: f64 = 2.5;

impl Engine {
    pub fn sync_mode(&self) -> SyncMode {
        self.ext.mode
    }

    /// Settings → SYNC. Turning it off mid-song keeps playing, on movy's own
    /// clock at the tempo it had.
    pub fn set_sync_mode(&mut self, mode: SyncMode) {
        if mode == self.ext.mode {
            return;
        }
        self.ext_let_go();
        self.ext = crate::ext_clock::ExtClock { mode, ..Default::default() };
    }

    /// `ext=` in the status: 1 following, 2 a clock is there but movy is not
    /// following it (stopped, or playing on alone), 0 neither.
    pub fn ext_status(&self) -> u8 {
        match (self.ext.following, self.ext.present) {
            (true, _) => 1,
            (false, true) => 2,
            _ => 0,
        }
    }

    /// The master's tempo is the tempo: the knob and the Set do not set it.
    pub(crate) fn ext_owns_tempo(&self) -> bool {
        self.ext.present
    }

    /// Play, Rec-from-stopped and a clip launch do not start the transport
    /// while the master owns it.
    pub(crate) fn local_start_refused(&self) -> bool {
        self.ext.mode == SyncMode::Midi
    }

    fn ext_deaf(&self) -> bool {
        self.ext.mode == SyncMode::Off || self.link.active() || self.solo_pass
    }

    /// One system realtime byte from the master.
    pub fn on_external_realtime(&mut self, status: u8, out: &mut Vec<OutEvent>) {
        if self.ext_deaf() {
            return;
        }
        match status {
            0xFA => self.ext.arm = Arm::Top,
            0xFB if !self.playing => {
                // A song's cursor does not survive a stop, so it restarts.
                let resume = self.ext.can_resume && self.song.is_empty();
                self.ext.arm = if resume { Arm::Resume } else { Arm::Top };
            }
            0xFC => {
                self.ext.arm = Arm::None;
                self.ext.following = false;
                self.ext.lost = false;
                if self.playing {
                    self.stop(out);
                    self.ext.can_resume = true;
                }
            }
            0xF8 => self.ext_tick(out),
            _ => {}
        }
    }

    /// Song Position, in sixteenths. Only 0 means anything here: back to the
    /// top, so the next Continue is a Start. The spec sends it while stopped.
    pub fn on_song_position(&mut self, sixteenths: u16) {
        if !self.ext_deaf() && !self.playing && sixteenths == 0 {
            self.ext.can_resume = false;
        }
    }

    /// Frames per external tick: measured, or until two ticks have been seen,
    /// what the tempo movy had says.
    fn ext_interval(&self) -> (f64, bool) {
        match self.ext.tempo.fast_interval() {
            Some(m) => (m, true),
            None => {
                let bpm = self.clock.bpm_x100() as f64;
                (self.clock.sample_rate() as f64 * 6000.0 / (bpm * EXT_PPQN as f64), false)
            }
        }
    }

    fn ext_tick(&mut self, out: &mut Vec<OutEvent>) {
        let now = self.frame_now;
        let gap = now.saturating_sub(self.ext.last_frame);
        self.ext.present = true;
        self.ext.last_frame = now;
        if self.ext.absorb && self.ext.arm == Arm::None {
            if (gap as f64) < self.ext_interval().0 / 2.0 {
                return;
            }
            self.ext.absorb = false;
        }
        self.ext.tempo.tick(now);
        if let Some(bpm) = self.ext.tempo.publish(self.clock.sample_rate()) {
            // Not `tempo_requested`, and not dirty: following a master is not
            // an edit to the Set.
            self.clock.set_bpm_x100(bpm);
        }
        match std::mem::take(&mut self.ext.arm) {
            Arm::Top => {
                if self.playing {
                    // Chains anchored on Start must hear this one too.
                    if self.emitting_clock {
                        self.emitting_clock = false;
                        out.push(OutEvent::Stop);
                    }
                    self.flush_gates(out);
                    if self.song.is_empty() {
                        self.start_transport();
                    } else {
                        self.play();
                    }
                } else {
                    self.play();
                }
                self.ext_anchor(0);
            }
            Arm::Resume => {
                self.playing = true;
                self.ext_anchor(self.master_tick);
            }
            Arm::None if self.ext.following => self.ext.ticks += 1,
            Arm::None if self.ext.lost && self.playing => {
                // The clock is back and nobody said Stop: movy ran on at the
                // same tempo, so it is within half an external tick of where
                // the master is. This `F8` is the nearest one.
                let at = self.master_tick as f64 - 1.0 + self.clock.tick_fraction();
                let nearest = (at.max(0.0) / SUB as f64).round() as u64 * SUB;
                self.ext_anchor(nearest);
                self.ext.absorb = true;
            }
            Arm::None => {}
        }
    }

    /// This `F8` is master tick `base`; follow from it.
    fn ext_anchor(&mut self, base: u64) {
        self.ext.base = base;
        self.ext.ticks = 0;
        self.ext.frac = 0.0;
        self.ext.following = true;
        self.ext.lost = false;
        self.ext.absorb = false;
        self.ext.can_resume = false;
    }

    /// Stop following and hand the playhead to the internal clock, from where
    /// it is.
    fn ext_let_go(&mut self) {
        if self.ext.following {
            self.ext.following = false;
            self.clock.reset();
            self.clock.tick = self.master_tick;
        }
    }

    /// Once per block, after `frame_now` has moved to the block's end: how
    /// many master ticks the master's clock says are due, or None when the
    /// internal clock should say.
    pub(super) fn ext_follow_ticks(&mut self) -> Option<u64> {
        let silent = self.frame_now - self.ext.last_frame;
        if self.ext.present && silent > self.clock.sample_rate() as u64 / 2 {
            self.ext.present = false;
            self.ext.tempo.clear();
        }
        if !self.ext.following {
            return None;
        }
        if !self.playing || self.link.active() {
            self.ext_let_go();
            return None;
        }
        let (interval, measured) = self.ext_interval();
        // A guessed rate is good enough to place ticks, not to call the clock
        // gone: that case waits for the half second above.
        if !self.ext.present || (measured && silent as f64 > interval * LET_GO_TICKS) {
            // A pulled cable, not a Stop: play on at the tempo we had. The
            // playhead held still while we waited, and the master did not, so
            // first catch up to where its rate says it is by now. That keeps
            // movy on its grid for when the clock returns.
            let run = if measured { (silent as f64 / interval * SUB as f64) as u64 } else { 0 };
            let due = self.ext.base + self.ext.ticks * SUB + run + 1;
            let owed = due.saturating_sub(self.master_tick).min(MAX_TICKS_PER_BLOCK);
            self.ext.following = false;
            self.ext.lost = true;
            self.ext.tempo.clear();
            self.clock.reset();
            self.clock.tick = self.master_tick + owed;
            return Some(owed);
        }
        let pos = self.ext.position(self.frame_now, interval);
        self.ext.frac = pos.fract();
        // Master tick `n` is due once the playhead reaches `n`.
        let due = self.ext.base + pos as u64 + 1;
        Some(due.saturating_sub(self.master_tick).min(MAX_TICKS_PER_BLOCK))
    }
}
