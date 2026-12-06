/* browser-test/logic/song-key.mjs — the Set's ROOT and KEY reach the engine,
 * which is where a plugin reads them (schwung's move_info_read(): root_note,
 * scale). What the engine then answers is its own test
 * (engine/crates/movy-dsp/src/move_info.rs).
 *
 * Run by browser-test/logic.mjs.
 */

import { ok, eq, _log, installMockFs, uninstallMockFs, keyboardState } from './harness.mjs';

export async function run() {
    const { installMockEngine, uninstallMockEngine } = await import('../mock-engine.mjs');
    const { seqEngineTick, resetSeqEngine } = await import('../../dist/esm/seq/engine.js');
    const { applyRootPc, applyScaleIdx } = await import('../../dist/esm/seq/main-page-apply.js');
    const { applyUiState, resetUiState } = await import('../../dist/esm/seq/ui-state.js');
    const { SCALES } = await import('../../dist/esm/seq/scales.js');
    const { paramStats } = await import('../../dist/esm/host/param.js');
    const { syncSongKey, resetSongKey } = await import('../../dist/esm/seq/song-key.js');

    _log('\nSong key: ROOT and KEY published for plugins');
    installMockFs();
    resetUiState();
    let eng = installMockEngine();
    resetSeqEngine();
    seqEngineTick();   // boot
    seqEngineTick();
    eq('a fresh engine is told the Set\'s key', eng.params.songkey, '0,Major');

    applyRootPc(9);
    seqEngineTick();
    eq('ROOT moves the published root', eng.params.songkey, '9,Major');
    applyScaleIdx(SCALES.findIndex((s) => s.name === 'Dorian'));
    seqEngineTick();
    eq('KEY moves the published scale', eng.params.songkey, '9,Dorian');

    /* Nothing calls the publisher on these paths; the tick's compare finds them. */
    applyUiState(JSON.stringify({ rootPc: 4, scale: 1, mode: 0, layout: 0, oct: [4, 4, 4, 4, 4, 4, 4, 4] }));
    seqEngineTick();
    eq('a loaded Set brings its own key', eng.params.songkey, '4,Minor');
    resetUiState();
    seqEngineTick();
    eq('a blank Set is back in C major', eng.params.songkey, '0,Major');

    /* A plugin matches on the name: the screen's abbreviation is not one. */
    const told = SCALES.map((s, i) => {
        keyboardState.scale = i;
        seqEngineTick();
        return eng.params.songkey.split(',')[1];
    });
    eq('abbreviated scales go out in full',
        SCALES.map((s, i) => (/\b(Min|Maj|Penta|Harm|Mel)\b/.test(told[i]) ? s.name : '')).join(''), '');
    ok('Blues says which', told[SCALES.findIndex((s) => s.name === 'Blues')] === 'Minor Blues');
    ok('every name fits move_info\'s 24-byte field', told.every((n) => n.length < 24 && /^[\x20-\x7e]+$/.test(n)),
        told.join('|'));
    eq('and no two scales share a name', new Set(told).size, SCALES.length);

    /* The cost: an unchanged key writes nothing. */
    const before = paramStats().sets;
    for (let i = 0; i < 200; i++) seqEngineTick();
    eq('200 idle ticks send no key', paramStats().sets, before);
    let sends = 0;
    for (let i = 0; i < 200; i++) syncSongKey(() => { sends++; });
    eq('an unchanged key is never resent', sends, 0);

    /* A restarted engine knows nothing, and is told without anything changing. */
    keyboardState.rootPc = 7;
    seqEngineTick();
    resetSeqEngine(); uninstallMockEngine();
    eng = installMockEngine();
    seqEngineTick();
    seqEngineTick();
    eq('a new engine hears the key again', eng.params.songkey, '7,Chromatic');

    uninstallMockEngine(); uninstallMockFs();
    resetUiState(); resetSongKey(); resetSeqEngine();
}
