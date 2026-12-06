/* External MIDI clock on/off — the SYNC row on the Settings page.
 *
 * MIDI: a master on the USB-A port owns transport and tempo. Its Start,
 * Continue and Stop play and stop movy, Play on Move does nothing, and the
 * tempo is the master's (engine/ext_clock.rs has the rules). OFF: every clock
 * byte is ignored, which is what a keyboard that happens to send clock needs.
 *
 * Kept for this Move in prefs.json, not per Set, like LINK: it is about what
 * is plugged in, not about the song. The engine is told on every boot (a fresh
 * engine starts with it off) and on every change. */

import { paramSet } from '../host/param.js';
import { readPrefSync, writePrefSync } from './prefs.js';

let on: boolean | null = null;   /* null = not read from prefs yet */

export function syncSettingOn(): boolean {
    if (on === null) on = readPrefSync();
    return on;
}

export function pushSyncSetting(set: (key: string, value: string) => void): void {
    set('sync', syncSettingOn() ? '1' : '0');
}

/** Jog click on the row. */
export function syncSettingToggle(): void {
    set(!syncSettingOn());
}

/** Knob 1 on the row: right is MIDI, left is OFF. True when the value moved. */
export function syncSettingTurn(delta: number): boolean {
    if (delta === 0 || (delta > 0) === syncSettingOn()) return false;
    set(delta > 0);
    return true;
}

function set(next: boolean): void {
    on = next;
    writePrefSync(next);
    paramSet('sync', next ? '1' : '0');
}

export function syncSettingLabel(): string {
    return syncSettingOn() ? 'MIDI' : 'OFF';
}

export function resetSyncSetting(): void {
    on = null;
}
