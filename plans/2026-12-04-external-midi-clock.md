# External MIDI clock: movy as a slave to a hardware sequencer

**Goal:** a sequencer on Move's USB-A port that sends MIDI clock (`F8`),
Start (`FA`), Continue (`FB`), Stop (`FC`) and a "reset" drives movy's
transport and tempo. movy starts, stops and stays in time with it.

**Status:** plan only, nothing implemented. Branch `external-clock`.

**Short version:** most of the engine half already exists and is tested. It was
built in July 2026 to follow *Move's own* sequencer under the overtake host.
The standalone host (movy-host) throws realtime bytes away before the engine
sees them, and the follower's rules ("never start, never stop, just borrow the
tempo") are the wrong ones for a real master. So the work is: prove the bytes
arrive, open the door in the host, give the follower master/slave rules behind
a setting, and fix four weaknesses the old follower could afford and a slave
cannot.

---

## 1. What is there already

| Piece | Where | State |
| --- | --- | --- |
| Clock follower: counts `F8`, measures tempo, locks the playhead to the tick count, launch-quantizes to the master's bar, falls back to the internal clock after 0.5 s of silence | `engine/crates/seq-core/src/engine.rs` — `on_external_realtime` (~l.1820), `follow_active`, the `following` branch of `advance_block` (~l.1873), fields `ext_*` (~l.184) | Works, 12 unit tests (~l.2989–3130). Written for Move's cable-0 transport |
| Entry point from the host | `engine/crates/movy-dsp/src/lib.rs` `on_midi` (~l.1408): any status `>= 0xF8` goes to `on_external_realtime` | Works, but nothing calls it with realtime today |
| Link beats MIDI clock while Link has peers | `on_external_realtime` returns early on `link.active()`; test `midi_clock_ignored_while_link_active` (`engine/link_tests.rs`) | Works, keep |
| Phase-trim machinery (rate offset that never touches the stored tempo) | `clock.rs` `trim_ppm`, `link_follow.rs` `trim_for` / `wrap_phase` / `next_bar` | Works, reusable if we ever want a smoothed follower (§4.2) |
| UI: `ext=` status field, `EXT` in the tempo cell | `src/seq/engine-status.ts:69`, `state.ts` `extSync`, `set-params-contract.ts:52` | Works |
| USB-A MIDI reaches movy-host | Cable 2 in the SPI RX mailbox; notes, mod wheel and pitch bend already go to the engine (`host/midi_in.c`, `ext_route.rs`, plan `2026-10-18-external-midi-keyboard.md`) | Works for voice messages |
| A settings row to copy | Settings → LINK: `src/seq/link-setting.ts`, `prefs.ts` `readPrefLink`, `flags-page.ts` `ACTION_ROWS`, engine param `link` | Template for a SYNC row |
| Clock to the chains | `OutEvent::Start/Clock/Stop` → `chains.broadcast_realtime`; `host_vtable.rs` `publish_clock` answers `get_bpm` / `get_beat_position` | Works on the internal clock |
| Test injection on the real input path | Test bus `INJECT_MIDI` feeds `midi_in_feed`, the same parser as the mailbox; `test-device/scenarios/ext-midi.ts` uses it for cable 2 | Works |

## 2. Why it does not work today

1. **movy-host drops the bytes.** `host/midi_in.c` `midi_in_feed`:
   `if (cin < 0x04 || cin > 0x0E) return 0;`. A realtime byte is USB-MIDI
   CIN `0xF`, Song Position is CIN `0x3`. `host/tests/test_host.c` asserts it
   ("realtime CIN dropped"). `site/manual/playing.md:92` says so to users.
2. **`audio.c` only forwards 3-byte notes**
   (`engine_on_midi(notes[i] + 1, 3, …)`), and `on_midi` sends every 3-byte
   EXTERNAL message to `ext_route` and returns before the realtime check.
3. **The follower's rules are for a peer, not a master.** Follow is automatic
   and only "while movy already plays". Tests pin it:
   `external_fa_does_not_start_movy`, `external_fc_keeps_movy_playing`.
4. **No Continue, no Song Position.** `FB` only sets a flag; `stop()` /
   `start_transport()` have no "resume where I stopped".

## 3. Unknowns only the device can answer (do these first)

Nothing has ever shown an external `F8` in movy-host's mailbox. The July work
read Move's *outgoing* clock, not incoming USB.

| # | Question | Why it matters |
| --- | --- | --- |
| U1 | Does the XMOS put realtime bytes from USB-A into the RX mailbox with Move's software not running, and as what (cable 2, CIN `0xF`)? | If not, there is nothing to follow and the plan stops for a re-think. **Likely yes** (user, 2026-12-05): Schwung under Move's software already follows this HexDrums through the H12, and the mailbox is the only way those bytes reach the Pi. What that does not show is the standalone case: Move's software may configure the XMOS for it, and Schwung's transport may have been hearing Move's re-sent clock on cable 0 (`shadow_transport.h`: `TRANSPORT_SRC_MOVE`) and not the raw cable-2 bytes movy-host will read |
| U2 | What does *this* sequencer send for "reset": `FA`, Song Position 0 (`F2 00 00`) then `FB`, or System Reset (`FF`)? Does it keep sending `F8` while stopped? | **Answered** (user, 2026-12-05): stock firmware sends nothing for reset. The user is modifying the HexDrums firmware and can make it send anything, with clock either always or only while playing. §4.6 says what to send |
| U3 | What is the 4-byte `timestamp` in each 8-byte RX event (`SPI_PROTOCOL.md`: `AblSpiMidiEvent`)? A sample or µs counter, or just a sequence number? | A real timestamp removes the one-block (2.9 ms) rounding from the tempo measurement |
| U4 | Can two `F8` share one frame (USB bunching)? Does `FA` arrive in the same frame as the first `F8`? | Order and count must survive `gather_input` |
| U5 | How late is movy against the master's own audio? | Sizes the offset in step 6 |
| U6 | Does the clock survive the CME H12, and on which USB port does Move see it? | **Answered: yes** (user, 2026-12-05). The same HexDrums → H12 → Move wiring already clocks Schwung, so the H12 passes realtime on a port Move reads. Its jitter is still measured with the rest in step 5 |

## 4. Design decisions

### 4.1 Where the work happens

Host forwards, engine decides, UI shows. Realtime never goes to the UI ring:
at 120 BPM that would be 48 extra JS callbacks a second for nothing. The engine
already owns musical truth and already runs before `advance_block` in the same
block (`audio.c`: `engine_on_midi` → `pq_service` → `engine_render`).

Only **cable 2** is accepted. Cable 0 is the surface now, and a realtime byte
there can only be noise or a test.

### 4.2 How to follow: keep the position slave, fix how it measures

Two candidates:

- **A. Position slave (what exists).** The playhead is a function of the
  master's tick count: `master_tick = ext_ticks × 4 + interpolation`. It cannot
  drift, it tracks a tempo sweep within one tick, and it is written and tested.
  Cost: each tick is seen at a block boundary, so up to one block (2.9 ms) of
  the master's jitter passes through.
- **B. Disciplined internal clock (the Link model).** The internal accumulator
  keeps firing ticks and the master only steers tempo and phase (`trim_ppm`).
  Smooth, and everything downstream is untouched. Cost: two control loops to
  tune; a fast tempo sweep overruns Link's ±0.5 % trim and its "re-anchor on
  the next bar" answer is wrong for a slave, which must follow the master's
  position, not wait for a bar.

**Recommendation: A.** The engine places notes on block boundaries anyway
(`OutEvent` carries no sample offset), so a block of clock jitter is the same
size as the engine's own resolution, and B's smoothness buys little for its
risk. Keep B as the fallback if the jitter test in step 2 fails its bound.

A needs four fixes, all in the engine:

1. **Steady published tempo.** Today each tick updates an EMA (α = 0.25) and
   writes it straight into `clock.set_bpm_x100`. At 120 BPM a tick is 7.18
   blocks, so intervals arrive as 7 or 8 blocks and read as 123 or 108 BPM. The
   EMA still ripples by about ±3 BPM. That number is what the screen shows and
   what chains read through `get_bpm`, so a tempo-synced delay would warble.
   Use two estimates: a fast one (about one beat) for interpolation, and a slow
   one (regression over up to two bars, reset when the fast one departs by
   > 2 %) for what is published. schwung's `shadow_transport.c` ("STEADY, held
   over a window") is the reference.
2. **Chains get no clock while following.** `advance_block` suppresses
   `OutEvent::Clock` while `following`, because under overtake schwung fed
   Move's clock to the slots itself. In standalone nothing does: arps, synced
   MIDI FX and breakbeat's slicer would stand still. Emit Start / Clock / Stop
   from movy's own master ticks in both modes (one code path), and give
   `beat_position` an interpolated fraction instead of `0.0`.
3. **The start is not clean.** After `FA` the interpolation already runs from
   the `FA` frame, so up to four master ticks fire before the first `F8`, then
   the playhead stalls for a tick. And a tick `n` appears to be serviced only
   when the target reaches `n + 1`, which puts every note one master tick late
   (5.2 ms at 120 BPM, and tempo-dependent). No interpolation while waiting for
   the first tick; service the downbeat in the block the first `F8` arrives.
   Pin both with tests before changing them.
4. **Clock presence and transport state are one flag.** `ext_running` is set by
   `FA`, by `FB` and by any `F8`, and cleared by `FC`. A master that keeps
   sending `F8` while stopped sets it again one tick after `FC`. Split it:
   *clock present* (an `F8` in the last 0.5 s, the tempo source) and *transport*
   (`Stopped`, `Armed { from }`, `Running`).

Put the state machine in a new pure module, `seq-core/src/ext_clock.rs`, with
`engine/ext_clock.rs` for the `Engine` glue, the way `link_follow.rs` and
`engine/link.rs` are split. `engine.rs` is 5,900 lines; this should shrink it.

### 4.3 What each message does (SYNC = MIDI)

| Message | movy stopped | movy playing |
| --- | --- | --- |
| `F8` | Tempo is measured and shown | Drives the playhead |
| `FA` Start | Arm from the top; play on the next `F8`, exactly as the Play button would (`play()`), no count-in | Flush gates, restart from the top on the next `F8` |
| `FB` Continue | Arm from where it stopped; play on the next `F8` | Nothing |
| `FC` Stop | Nothing | Stop like the Stop button; keep the position for `FB` |
| `F2` Song Position | `0` = back to the top (so `F2 0` + `FB` equals `FA`). Other values are ignored | Ignored (the spec sends it while stopped) |
| `FE` Active Sensing, `FF` System Reset | Dropped in the host | Dropped |
| Play button | **Does nothing** (user decision, 2026-12-05: in sync mode the master owns the transport). A short `EXT SYNC` toast says why. To play alone, set SYNC to OFF | — |
| Stop button | — | Stops movy only, as a way to silence it (user decision, 2026-12-05). The next `FA` / `FB` starts it again |
| Clock goes silent 0.5 s, no `FC` | — | Keep playing on the internal clock at the last tempo (existing; safe on a stage when a cable falls out) |

Because Play is inert in this mode, the old follower's "Play while the master
runs joins on its next bar" path (`ext_base`, test
`engaging_mid_song_waits_for_moves_next_bar`) has no caller left and is removed
in step 1.

With a Song active, `FB` restarts the arrangement from the top (`stop()` drops
the song cursor today). Say so in the manual, do not build around it.

### 4.4 The setting

Settings → **SYNC**: `OFF` / `MIDI`, default `OFF`. Kept per device in
`prefs.json` like LINK (it is about the room, not the song), pushed to the
engine at every boot as param `sync`. `OFF` ignores every realtime byte, which
is today's behaviour, so nobody's Set changes under them and a keyboard that
happens to send clock cannot grab the tempo.

Link with peers still wins over MIDI clock (existing rule). The tempo cell
shows `LNK` then.

### 4.5 Tempo and the Set

Following overwrites `clock.bpm_x100` with the master's tempo and keeps it
after the master leaves (existing). It must **not** mark the Set dirty: opening
movy next to a running master would otherwise add a version every time. The
tempo knob is inert while following (today it jumps and snaps back, see
`docs/tempo-knob-move-override-not-applied.md`).

### 4.6 What the HexDrums firmware should send

The master's firmware is ours to change, so the wire protocol is a choice.
Everything here is plain MIDI that any other slave also understands.

| On the HexDrums | Send |
| --- | --- |
| Always | `F8` at 24 per quarter note, **also while stopped** |
| Play from the top | `FA`, then the next `F8` is step 1 |
| Play from where it stopped (if it has that) | `FB`, then the next `F8` |
| Stop | `FC` |
| Reset while stopped | `F2 00 00` |
| Reset while playing | `FA` (movy restarts from the top on the next `F8`) |

- **Clock always on.** movy then knows the tempo before the first Start: the
  screen shows it, synced delays in the chains are already right, and the
  first beat is interpolated at the real tempo and not at whatever the Set
  stored. It also makes a pulled cable (clock goes silent, movy plays on)
  different from a Stop (`FC`, clock continues). Clock only while playing still
  works; the cost is a first beat interpolated at the tempo movy last knew.
- **`FA` goes between two ticks, and the next `F8` is the downbeat.** At least
  1 ms before that `F8` (the MIDI spec's figure). If the HexDrums restarts its
  step timer on Play, restart the clock's phase with it, so step 1 and that
  `F8` are the same instant. A fixed gap between them is a fixed offset on
  every note movy plays.
- **Not `FF`.** System Reset means "return to power-on state" to other gear on
  the same cable.

## 5. Issues and risks

| Risk | Handling |
| --- | --- |
| U1 fails: the XMOS does not forward realtime | Stop after step 0. Next move would be to sniff what Move's own software sends the XMOS when its MIDI sync setting changes |
| A lost tick is a permanent position error (the count *is* the position) | Realtime gets its own array in `gather_input`, not the 64-entry `notes` cap, and keeps arrival order. Count drops and expose them in `STATE` |
| movy sounds late against the master: USB (≤ 1 ms) + mailbox (≤ 2.9 ms) + output (`OUTPUT_LATENCY_US` = 5.8 ms, still marked CALIBRATE) | Measure (U5), then a SYNC OFFSET that looks ahead in the interpolation (step 6) |
| A freeze pass owns the transport (`play_alone`, `freeze_lock.rs`) and nothing guards it from `FA` / `FC` | Ignore external transport and do not follow while a freeze capture runs. Test it |
| Rec armed when `FA` arrives | No count-in on an external start; recording begins on the downbeat. `FC` ends the take (`stop()` already does) |
| Master tempo outside 20–300 BPM | The playhead still follows the ticks; only the published tempo clamps. Test at 15 and 320 |
| Tempo estimate at slow tempos: 20 BPM is one tick per 125 ms | The 0.5 s stale window still holds four ticks. Test it |
| Clock out to USB-A added later would echo back in | Out of scope here; note it in the module header |
| `ENGINE_VERSION` | Changes to the status string and params need the bump in both `movy-dsp/src/lib.rs` and `src/seq/constants.ts` |
| This machine's toolchain (checked 2026-12-05) | Done: schwung is at `../schwung` on v1.9.4; `npm ci`; `cargo test` green (534 + 375); `./scripts/run-gate.sh local` GREEN after `browser-test/abi-parity.mjs` and `track-colors.mjs` stopped hardcoding the upstream author's checkout path and read `SCHWUNG` / `../schwung` like everything else. **Missing:** `rustup` with the `aarch64-unknown-linux-gnu` target (`build-dsp.sh`, so `deploy.sh` and the device tier cannot build `dsp.so`), and `colima` / `docker` (no vdev tier). Steps 1–2 need neither; steps 0 and 3–5 need the first |

## 6. Steps

Each step is one commit that leaves the gate green. Run
`./scripts/run-gate.sh preflight` before step 0.

### Step 0 — Probe (device, no behaviour change)

- `host/audio.c` `gather_input`, hardware loop only: for an event `midi_in_feed`
  would drop on a cable other than 0 and 14, write a rate-limited log line with
  all 8 bytes and the frame number. It runs only for packets that are dropped
  today.
- Deploy, open movy, plug the sequencer in, press start / stop / reset, sweep
  the tempo. Read the log with `scripts/dev-probe.sh log`.
- The H12 is known good (U6), so if nothing shows the cause is on movy's side
  of the mailbox: the standalone case of U1.
- Write the answers to U1–U4 into this plan. **Stop here if U1 is "no".**
- Gate: local suites + `smoke` (it ships in movy-host).

### Step 1 — Engine: the state machine (`cargo test` only)

- New `seq-core/src/ext_clock.rs`: `ExtClock { mode, present, transport, ticks,
  fast/steady estimates, pending position }`, pure, no `Engine`.
- New `seq-core/src/engine/ext_clock.rs`: `on_external_realtime`,
  `on_song_position`, `set_sync_mode`, the follow branch of `advance_block`.
  Remove the `ext_*` fields from `engine.rs`.
- §4.2 fixes 1–4, §4.3 table, §4.5, the freeze guard.
- `resume_transport()` next to `start_transport()` for `FB`: `playing = true`
  without resetting `master_tick` or the tracks' `pos_tick`.
- Tests (in `engine/ext_clock_tests.rs`, modelled on `link_tests.rs`):
  one per row of the §4.3 table (including Play inert in MIDI mode, on the
  `play` command so the UI cannot bypass it); `OFF` ignores everything; Link
  precedence; stale clock; freeze. Rewrite the three tests whose meaning
  changes (`external_fa_does_not_start_movy`, `external_fc_keeps_movy_playing`,
  `no_internal_clock_emission_while_following`) and delete
  `engaging_mid_song_waits_for_moves_next_bar` with its code.
- Gate: local suites. Unreachable from the host until step 3, so no device run.

### Step 2 — Engine: timing quality (`cargo test` only)

A synthetic master in the tests: ticks at an exact tempo, each seen at the next
128-frame boundary, plus ±1 ms of random jitter. Assert:

- no tick lost or doubled over 10 minutes at 60, 120, 174 and 300 BPM;
- note-on error against the ideal grid stays within 2 blocks, and the mean
  offset is under half a block (this is what catches fix 3);
- steady 120.00 in → published tempo within ±0.1 BPM after two bars, and the
  integer on screen never changes;
- a ramp from 100 to 140 over 2 s is followed without a stall or a burst;
- `FA` then `F8` 30 ms later: nothing sounds before the `F8`.

If the 2-block bound cannot be met, this is the point to switch to model B.

### Step 3 — Host: open the door

- `host/midi_in.c`: on cable 2, CIN `0xF` with status `F8 / FA / FB / FC`
  and CIN `0x3` with status `F2` return a new code (`MIDI_IN_REALTIME`). They
  are not pushed to the UI ring and not fed to `surface_keys`. `FE` and `FF`
  dropped.
- `host/audio.c`: a separate `rt[16][4]` array; deliver before the notes, in
  order: `engine_on_midi(pkt + 1, 1, 1)` for realtime, length 3 for `F2`.
- `movy-dsp/src/lib.rs` `on_midi`: handle `status >= 0xF0` first, EXTERNAL
  only; `F2` → `on_song_position`. New param `sync`. `ext=` becomes
  `0` none, `1` following, `2` clock present but stopped.
- Bump `ENGINE_VERSION` in both places.
- Tests: `host/tests/test_host.c` `test_midi_in` (forwarded, absent from the UI
  ring, cable 0 still dropped, order kept, `FE` dropped); a `movy-dsp` test that
  a 3-byte `F2` does not reach `ext_route`.
- Gate: device tier, scoped: `smoke,ext-midi,seq,link,testbus`. It touches the
  audio thread's input path, but with `sync` off the engine ignores what is
  forwarded, so the scoped run is enough.

### Step 4 — UI: SYNC row and what the screen says

- `src/seq/sync-setting.ts` (copy of `link-setting.ts`), `prefs.ts`
  `readPrefSync` / `writePrefSync`, a `SYNC` entry in `flags-page.ts`
  `ACTION_ROWS`, value in `flags-page-vm.ts`, pushed at boot beside
  `pushLinkSetting`.
- `engine-status.ts`: parse `ext` as a number; `EXT` in the tempo cell for 1
  and 2. Tempo knob inert while `ext` is 1. Play pressed while SYNC is MIDI
  shows the `EXT SYNC` toast (the engine refuses the command either way).
- Tests: a `browser-test/logic/` module for the setting (prefs round trip, boot
  push, knob inert, cell text); `screenshot.mjs` Settings baseline changes, so
  `--update` then `node scripts/site/build-assets.mjs`.
- Performance: `browser-test/perf.mjs` gets a case that feeds 1,000 realtime
  packets and asserts zero extra `onMidiMessage*` calls, IPC calls and repaints.
- Gate: vdev tier (pure UI), then deploy.

### Step 5 — Device scenario and the real sequencer

- `test-device/scenarios/ext-clock.ts`: `sync=1`; inject `2F FA 00 00`, then
  `2F F8 00 00` at 30 BPM (83 ms apart, slow enough for the harness to pace
  over the network); assert `play=1`, `ext=1`, `tick` advancing, `bpm` within
  15 %; `FC` → `play=0`; `FB` → resumes at the same `tick`; `sync=0` → `FA`
  does nothing. Timing itself stays pinned in `cargo test`.
- Device tier, scoped: `smoke,ext-clock,ext-midi,seq,link`.
- By hand with the sequencer: start, stop, continue, reset, tempo sweep, pull
  the cable while playing, record a clip under external start, a chain with an
  arp or synced delay. Record movy's click and the master's click together and
  note the offset (U5).
- Performance on the box: frame stats (`testbus` scenario) with a 300 BPM clock
  running against the same run without one. Expect no measurable change; the
  per-tick work is a few additions, no allocation, no lock.

### Step 6 — SYNC OFFSET (only if U5 says it is needed)

A value row under SYNC, in ms, negative = earlier. The engine adds it to the
interpolation's "now". If U3 found a usable timestamp, use it for the tempo
estimate in the same step.

### Step 7 — Docs

- `site/manual/playing.md`: replace "MIDI clock are ignored" with a short
  section (plug in, Settings → SYNC → MIDI, what Start / Stop / Continue do,
  `EXT` in the tempo cell). Read `docs/MANUAL-GUIDE.md` first.
- `site/reference/controls.md`: the SYNC row.
- `README.md`: one headline bullet. `CHANGELOG.md`.
- `docs/standalone/movy-host.md` and `inventory.md` §5: realtime now reaches
  the engine.

## 7. The setup, and decisions taken (user, 2026-12-05)

- **Master:** Erica Synths HexDrums, a hardware drum machine with an xoxbox
  style sequencer. It must be the master: it does not follow an external clock
  well.
- **Wiring:** HexDrums USB → CME H12 (USB MIDI host/router) → Move's USB-A.
  So Move hosts the H12, not the HexDrums, and the H12's routing and filters
  sit in the clock's path.
- **Play button in sync mode:** does nothing. The master owns the transport.
- **SYNC default:** `OFF`.
- **Stop button in sync mode:** silences movy only. The master keeps running,
  and its next `FA` / `FB` starts movy again.

## 8. Out of scope

Clock **out** to USB-A, Song Position other than 0 (locating every track
mid-song is the one expensive piece, and a pattern machine as master never
asks for it), MIDI Time Code, time signatures other than 4/4, CC
mapping, following clock on any cable but 2.

## 9. As built (2026-12-05)

Steps 1–5 and 7 are implemented on branch `external-clock`; step 0's probe is
in the build (`host/audio.c` `probe_system`) and waits for the real sequencer;
step 6 waits for that measurement. Where the code differs from the text above,
the code is right:

- **Clock goes silent (4.2 fix 4, 4.3).** Not "0.5 s, then play on". movy lets
  go after **2.5 external ticks** of silence (52 ms at 120 BPM), measured
  against the master's own interval, and first catches up to where the
  master's rate says it is by then, so it stays on the master's grid. When
  `F8` returns with no Start or Stop in between, it locks back onto the nearest
  tick, and a burst of delayed `F8`s that follows is counted once. The 0.5 s
  figure is now only how long a silent clock still counts as *present* (the
  tempo source, `ext=2`).
- **Steady tempo (4.2 fix 1).** A least-squares fit over up to **one bar** (96
  intervals), not two. It is republished only when it leaves the shown value by
  1 part in 700 (0.17 BPM at 120), not by a fixed ±0.1 BPM: block rounding
  ripples in proportion to the tempo. A 3 % departure of the one-beat estimate
  shrinks the window to a beat, so a tempo change is followed inside two beats.
- **Timing bound tested (step 2).** Every note within two blocks late and one
  block early of the master's grid, mean offset between 0 and 1 block, at 60 /
  120 / 174 / 300 BPM with ±1 ms of jitter; no tick lost or doubled in ten
  minutes. "Mean under half a block" was not reachable: a tick is serviced in
  the block after its `F8` arrived, by construction.
- **A lost `F8` is not repaired.** movy is then one external tick behind until
  the master's next Start. USB does not drop bytes; `rt_dropped` in the test
  bus's `STATE` counts the one place movy-host could (more than 48 system
  packets in one 2.9 ms frame).
- **A freeze's silent pass ignores the master** (Start and Stop included), like
  Link does. The freeze finishes; the next Start is obeyed.
- **Rec from stopped** arms recording (`pending_rec`) with no count-in; the
  master's Start begins the take.
- **Song Position** reaches the engine (cable 2, CIN `0x3`) and only `0` while
  stopped means anything: the next Continue is a Start.
- **Tests:** `seq-core` `ext_clock.rs` (5) and `engine/ext_clock_tests.rs`
  (17), `movy-dsp` `lib_ext_clock_tests.rs` (2), `host/tests/test_host.c`
  (`test_midi_in`), `browser-test/logic/ext-sync.mjs`, one `perf.mjs` check
  (following makes the UI write nothing), device scenario
  `test-device/scenarios/ext-clock.ts`.

### Found on the way (this machine and this Move)

- The device harness reads `debug.log`, which only fills while
  `/data/UserData/schwung/debug_log_on` exists. Without it every scenario fails
  at the fixture with "chains never reached the fixture".
- After an `ENGINE_VERSION` bump the harness's first run restarts movy-host a
  second before it ships the new `ui.js`: the screen says `ENGINE MISMATCH` and
  that run fails. Close movy and run again.
- `build-dsp.sh` / `build-host.sh` read the glibc ceiling with `objdump -T`:
  the messense cross toolchain's `nm` (binutils 2.29) prints no versions.
- `abi-parity.mjs` and `track-colors.mjs` had the upstream author's schwung
  path hardcoded; they use `SCHWUNG` / `../schwung` now.

### Still open

- U1, U3, U4: read the `midi in: system cable …` lines with the HexDrums
  plugged in and playing. U5: listen, and decide on step 6.
