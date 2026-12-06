/* A MIDI master on USB-A (cable 2) drives movy: Settings → SYNC on MIDI.
 *
 * What it proves: a cable-2 realtime byte enters movy-host's RX parser
 * (INJECT_MIDI is the same parser as the SPI mailbox), is handed to the engine
 * on the audio thread, and the engine's follower (seq-core ext_clock.rs) acts
 * on it. The rules themselves are pinned off the device, in
 * engine/ext_clock_tests.rs; here it is the path, end to end.
 *
 * The "master" is this harness, one `F8` per bus round trip, so its tempo is
 * slow and uneven. That is fine: the playhead follows the tick COUNT. Checks on
 * the count allow the three master ticks movy runs on between two `F8`s.
 *
 * SYNC is set on the engine directly, not through the Settings page, so
 * prefs.json is untouched and the next open is back to what the user had.
 *
 * Covers:
 *   X1 SYNC off: Start and clock are ignored
 *   X2 clock without Start: stopped, but the tempo is already the master's
 *   X3 Start plays on the next F8 and the playhead is the tick count
 *   X4 a silent clock (pulled cable) plays on alone, and a returning one locks
 *   X5 Stop stops; Play on Move does not start it again
 *   X6 Continue resumes in place; Start while playing restarts from the top
 *   X7 no realtime byte was dropped on the way to the engine
 */
import { scenario } from '../runner.js';
import { Device } from '../device.js';
import { Probe } from '../probe.js';
import * as fixture from '../fixture.js';
import type { Packet } from '../midi.js';

const rt = (b: number): Packet => [0x2F, b, 0, 0];
const CLOCK = rt(0xF8), START = rt(0xFA), CONTINUE = rt(0xFB), STOP = rt(0xFC);
/* Song Position 0, a three-byte system common message. */
const SPP_ZERO: Packet = [0x23, 0xF2, 0, 0];
const PLAY_DOWN: Packet = [0x0B, 0xB0, 85, 127];
const PLAY_UP: Packet = [0x0B, 0xB0, 85, 0];
/* Frames between two F8s: 58 ms, about 43 BPM before the bus's own delay.
 * Slow on purpose: movy lets go after 2.5 ticks of silence (145 ms here), and
 * a status read must fit well inside that. */
const TICK_FRAMES = 20;
/* Master ticks per F8 (96 PPQN over 24). */
const SUB = 4;

scenario('ext-clock', async (t) => {
    fixture.setHost(t.host);
    const dev = new Device(t.tx);
    const probe = new Probe(t.tx);
    const hb = t.tx.hostBus!;

    await fixture.ensure(t.tx, () => dev.open(probe), () => dev.close(probe));
    await dev.deployUi();
    await dev.open(probe);

    const status = async (): Promise<Record<string, number>> => {
        const s = await t.tx.engineGet('status');
        return Object.fromEntries(s.split(' ').map((kv) => {
            const [k, v] = kv.split('=');
            return [k, Number(v)];
        }));
    };
    const show = (s: Record<string, number>) => `play=${s.play} ext=${s.ext} tick=${s.tick} bpm=${s.bpm}`;
    /* `n` F8s. No wait after the last one: the caller reads the status while
     * movy is still inside that tick. */
    const clock = async (n: number): Promise<void> => {
        for (let i = 0; i < n; i++) {
            if (i) await t.tx.frames(TICK_FRAMES);
            await t.tx.uiMidi(CLOCK);
        }
    };
    /* The playhead after an anchor F8 and `more` further ones. */
    const within = (tick: number, base: number, more: number) =>
        tick >= base + more * SUB && tick <= base + more * SUB + SUB;

    const dropped0 = (await hb.state()).rt_dropped ?? -1;
    const own = await status();
    t.note('ownTempo', own.bpm);

    try {
        /* ── X1 ─────────────────────────────────────────────────────────── */
        await t.tx.uiMidi(START);
        await clock(30);
        let s = await status();
        t.check('x1-off-ignores', 'with SYNC off, Start and clock change nothing',
            s.play === 0 && s.ext === 0 && s.bpm === own.bpm,
            { expected: `play=0 ext=0 bpm=${own.bpm}`, actual: show(s) });

        await t.tx.engineSet('sync', '1');

        /* ── X2 ─────────────────────────────────────────────────────────── */
        await clock(30);
        s = await status();
        t.check('x2-tempo-before-start', 'clock without Start: stopped, at the master\'s tempo',
            s.play === 0 && s.ext === 2 && s.bpm !== own.bpm && s.bpm >= 2000 && s.bpm < 5000,
            { expected: 'play=0 ext=2, bpm between 20 and 50', actual: show(s) });

        /* ── X3 ─────────────────────────────────────────────────────────── */
        await t.tx.frames(TICK_FRAMES);
        await t.tx.uiMidi(START);
        s = await status();
        t.check('x3-start-waits', 'Start alone plays nothing: the next F8 is the downbeat',
            s.play === 0, { expected: 'play=0', actual: show(s) });
        await clock(1 + 40);
        s = await status();
        t.check('x3-follows-count', 'after Start + 41 F8s the playhead is 40 ticks in',
            s.play === 1 && s.ext === 1 && within(s.tick, 0, 40),
            { expected: `play=1 ext=1 tick ${40 * SUB}..${41 * SUB}`, actual: show(s) });

        /* ── X4 ─────────────────────────────────────────────────────────── */
        await t.tx.frames(260);   // 750 ms of silence: let go, then clock gone
        const alone = await status();
        t.check('x4-plays-on', 'a silent clock is not a Stop: movy plays on alone',
            alone.play === 1 && alone.ext === 0 && alone.tick > s.tick + 4 * SUB,
            { expected: `play=1 ext=0 tick > ${s.tick + 4 * SUB}`, actual: show(alone) });
        await clock(8);
        s = await status();
        t.check('x4-locks-back', 'when the clock returns, movy follows it again',
            s.play === 1 && s.ext === 1, { expected: 'play=1 ext=1', actual: show(s) });

        /* ── X5 ─────────────────────────────────────────────────────────── */
        await t.tx.uiMidi(STOP);
        await t.tx.frames(2);
        const stopped = await status();
        t.check('x5-stop', 'Stop stops movy', stopped.play === 0, { expected: 'play=0', actual: show(stopped) });
        await t.tx.uiMidi(PLAY_DOWN);
        await t.tx.uiMidi(PLAY_UP);
        await t.tx.frames(40);
        s = await status();
        t.check('x5-play-refused', 'Play on Move does not start a transport the master owns',
            s.play === 0, { expected: 'play=0', actual: show(s) });

        /* ── X6 ─────────────────────────────────────────────────────────── */
        await t.tx.uiMidi(CONTINUE);
        await clock(1 + 12);
        s = await status();
        t.check('x6-continue', 'Continue resumes where Stop left the playhead',
            s.play === 1 && s.ext === 1 && within(s.tick, stopped.tick, 12),
            { expected: `play=1 tick ${stopped.tick + 12 * SUB}..${stopped.tick + 13 * SUB}`, actual: show(s) });
        await t.tx.frames(TICK_FRAMES);
        await t.tx.uiMidi(START);
        await clock(1 + 6);
        s = await status();
        t.check('x6-restart', 'Start while playing restarts from the top',
            s.play === 1 && within(s.tick, 0, 6),
            { expected: `play=1 tick ${6 * SUB}..${7 * SUB}`, actual: show(s) });
        await t.tx.uiMidi(STOP);
        await t.tx.uiMidi(SPP_ZERO);
        await t.tx.frames(2);
        s = await status();
        t.check('x6-stop-again', 'Stop, then Song Position 0, leaves movy stopped',
            s.play === 0, { expected: 'play=0', actual: show(s) });

        /* ── X7 ─────────────────────────────────────────────────────────── */
        const dropped = (await hb.state()).rt_dropped ?? -1;
        t.check('x7-none-dropped', 'every realtime byte reached the engine',
            dropped0 >= 0 && dropped === dropped0, { expected: `rt_dropped=${dropped0}`, actual: `rt_dropped=${dropped}` });
    } finally {
        await t.tx.engineSet('sync', '0').catch(() => undefined);
        await t.tx.engineSet('cmd', 'stop').catch(() => undefined);
        await t.tx.engineSet('cmd', `bpm ${own.bpm}`).catch(() => undefined);
    }
}, { needs: 'testbus' });
