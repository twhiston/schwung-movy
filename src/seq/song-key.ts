/* The Set's key, told to the engine so a plugin can read it.
 *
 * A module asks for the key with schwung's `move_info_read()` (`root_note`,
 * `scale`); under movy the engine answers that call (engine `move_info.rs`),
 * and ROOT and KEY are the UI's. Pushed by comparison every UI tick, as
 * pad-route.ts is and for its reason: what changes the key (the two knobs,
 * undo, a Set load, a reset) is a list that would rot. Two integer compares
 * when nothing moved, one queued set when something did.
 *
 * The scale goes out under its full name: `move_info.h` carries a name, and a
 * module written for Schwung matches on the unabbreviated spelling. */

import { keyboardState } from '../keyboard/state.js';
import { SCALES } from './scales.js';

let sentPc = -1;
let sentScale = -1;

export function syncSongKey(send: (key: string, value: string) => void): void {
    const pc = keyboardState.rootPc;
    const scale = keyboardState.scale;
    if (pc === sentPc && scale === sentScale) return;
    sentPc = pc;
    sentScale = scale;
    const s = SCALES[scale] ?? SCALES[0];
    send('songkey', pc + ',' + (s.full ?? s.name));
}

/** A fresh engine knows no key; forget what the last one was told. */
export function resetSongKey(): void {
    sentPc = -1;
    sentScale = -1;
}
