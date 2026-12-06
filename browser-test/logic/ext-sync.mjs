/* browser-test/logic/ext-sync.mjs — Settings → SYNC (follow a MIDI clock on
 * USB-A): the setting, what it tells the engine, and what the UI stops doing
 * while a master owns the transport. The following itself is the engine's
 * (engine/crates/seq-core/src/engine/ext_clock_tests.rs).
 *
 * Run by browser-test/logic.mjs.
 */

import { ok, eq, _log, installMockFs, uninstallMockFs } from './harness.mjs';

export async function run() {
    const { installMockEngine, uninstallMockEngine } = await import('../mock-engine.mjs');
    const { seqEngineTick, resetSeqEngine, parseStatusForTest } = await import('../../dist/esm/seq/engine.js');
    const { seqState, resetSeqState } = await import('../../dist/esm/seq/state.js');
    const { seqHandleMidi } = await import('../../dist/esm/seq/router.js');
    const { seqToastText } = await import('../../dist/esm/seq/render.js');
    const { applyTempoX100 } = await import('../../dist/esm/seq/main-page-apply.js');
    const { readPrefSync } = await import('../../dist/esm/seq/prefs.js');
    const { flagsPageJog, resetFlagsPage, syncRowSelected } = await import('../../dist/esm/seq/flags-page.js');
    const { flagsKnobLevel, buildFlagsPageVM } = await import('../../dist/esm/seq/flags-page-vm.js');
    const {
        syncSettingOn, syncSettingToggle, syncSettingTurn, syncSettingLabel, resetSyncSetting,
    } = await import('../../dist/esm/seq/sync-setting.js');

    const CC = 0xB0, PLAY = 85;
    const verbs = (eng) => eng.ops.map((o) => String(o).split(' ')[0]);
    const press = (cc) => { seqHandleMidi([CC, cc, 127], false); seqHandleMidi([CC, cc, 0], false); seqEngineTick(); };

    /* ── The setting: off by default, durable, pushed to every new engine ── */
    {
        _log('\nSYNC setting');
        installMockFs();
        resetSyncSetting();
        ok('a fresh install has SYNC off', !readPrefSync() && !syncSettingOn());
        eq('and the row says OFF', syncSettingLabel(), 'OFF');

        let eng = installMockEngine();
        resetSeqEngine();
        seqEngineTick();
        eq('off is pushed on boot', eng.params.sync, '0');

        syncSettingToggle();
        eq('a click turns it on in the engine', eng.params.sync, '1');
        ok('and stores it for this Move', readPrefSync());
        eq('the row says MIDI', syncSettingLabel(), 'MIDI');

        resetSyncSetting(); resetSeqEngine(); uninstallMockEngine();
        eng = installMockEngine();
        seqEngineTick();
        eq('a restart tells the new engine to follow again', eng.params.sync, '1');
        syncSettingToggle();
        eq('a second click turns it off', eng.params.sync, '0');
        ok('and stores that', !readPrefSync());

        /* Knob 1 on the row: right is MIDI, left is OFF, further is nothing. */
        resetFlagsPage();
        flagsPageJog(2);
        ok('SYNC is the third row', syncRowSelected());
        eq('knob_led_sync_off', flagsKnobLevel(), 0);
        ok('turning left at OFF does nothing', !syncSettingTurn(-1));
        ok('sync_knob_right_turns_on', syncSettingTurn(1) && syncSettingOn());
        eq('and the engine is told', eng.params.sync, '1');
        eq('knob_led_sync_on', flagsKnobLevel(), 1);
        eq('and the row draws MIDI', buildFlagsPageVM().rows[2].value, 'MIDI');
        ok('turning right again does nothing', !syncSettingTurn(3));
        ok('sync_knob_left_turns_off', syncSettingTurn(-2) && !syncSettingOn());
        eq('and the engine hears that too', eng.params.sync, '0');

        uninstallMockEngine(); uninstallMockFs();
        resetSyncSetting(); resetFlagsPage(); resetSeqEngine();
    }

    /* ── Play belongs to the master; Stop is still movy's ─────────────────── */
    {
        _log('\nSYNC: Play and the tempo knob');
        installMockFs();
        resetSyncSetting(); resetSeqState();
        const eng = installMockEngine();
        resetSeqEngine();
        seqEngineTick();

        press(PLAY);
        ok('with SYNC off Play plays', verbs(eng).includes('play') && seqState.playing);
        press(PLAY);
        ok('and stops', verbs(eng).includes('stop') && !seqState.playing);

        syncSettingToggle();
        seqEngineTick();
        eng.ops.length = 0;
        press(PLAY);
        ok('with SYNC on MIDI a stopped Play sends nothing', !verbs(eng).includes('play'), verbs(eng).join(','));
        ok('and the mirror stays stopped', !seqState.playing);
        eq('and says why', seqToastText(), 'EXT SYNC');

        /* The master started movy: Play is now Stop, and silences it. */
        seqState.playing = true;
        press(PLAY);
        ok('while playing, Play still stops movy', verbs(eng).includes('stop') && !seqState.playing);

        /* Link with peers outranks MIDI clock, so Play is Link's again. */
        seqState.linkOn = true; seqState.linkPeers = 1;
        eng.ops.length = 0;
        press(PLAY);
        ok('with Link peers Play is not refused', verbs(eng).includes('play'));
        seqState.linkOn = false; seqState.linkPeers = 0; seqState.playing = false;

        /* ext=1 following, ext=2 a clock is there but movy is stopped: both
         * mean the tempo is the master's. */
        parseStatusForTest('play=0 tick=0 bpm=12000 ext=0');
        ok('ext=0 is movy\'s own tempo', !seqState.extSync);
        parseStatusForTest('play=0 tick=0 bpm=12000 ext=2');
        ok('ext=2 (clock present, stopped) is external', seqState.extSync);
        parseStatusForTest('play=1 tick=0 bpm=12000 ext=1');
        ok('ext=1 (following) is external', seqState.extSync);

        seqEngineTick();
        eng.ops.length = 0;
        const before = seqState.bpmX100;
        applyTempoX100(before + 500);
        seqEngineTick();
        eq('the tempo knob does not move the number', seqState.bpmX100, before);
        ok('and sends nothing', !verbs(eng).includes('bpm'), verbs(eng).join(','));

        parseStatusForTest('play=0 tick=0 bpm=12000 ext=0');
        applyTempoX100(before + 500);
        seqEngineTick();
        ok('with the clock gone the knob is movy\'s again', verbs(eng).includes('bpm'));

        uninstallMockEngine(); uninstallMockFs();
        resetSyncSetting(); resetSeqState(); resetSeqEngine();
    }
}
