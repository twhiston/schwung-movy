/* Surface input: what the shim + shadow_ui did between the SPI mailbox and an
 * overtake module, reduced to the part movy relies on.
 *
 * Every packet reaches the UI (onMidiMessageInternal / External); a cable-0
 * note with d1 >= 10 (pads, steps — not knob touches) ALSO goes straight to
 * the engine's on_midi on the audio thread, which is the shim's pad path
 * (schwung_shim.c, "Deliver internal cable-0 note events"). A cable-2 (USB-A)
 * note, mod wheel or pitch bend goes there too, marked EXTERNAL, and so does a
 * cable-2 clock or transport byte, which goes nowhere else. Hardware, the
 * test bus and the schwung-midi-inject ring all enter through midi_in_feed,
 * so an injected press is indistinguishable from a real one — the overtake
 * two-ring split does not exist here. */
#ifndef MH_MIDI_IN_H
#define MH_MIDI_IN_H

#include <stdint.h>

/* What a packet is to the engine, beyond being UI input. */
#define MIDI_IN_NOTE     1   /* a note it sounds: a pad, or a USB-A key or wheel */
/* A master's clock on USB-A (cable 2): F8, FA / FB / FC, and Song Position
 * (F2 lsb msb). ENGINE ONLY, never the UI ring: at 24 per quarter note that
 * is 48 JS calls a second at 120 BPM for a byte the UI has no use for.
 * plans/2026-12-04-external-midi-clock.md. */
#define MIDI_IN_REALTIME 2

/* Audio thread. Returns MIDI_IN_NOTE, MIDI_IN_REALTIME or 0. */
int  midi_in_feed(const uint8_t pkt[4], uint64_t now_ms);
/* UI thread. */
int  midi_in_ui_pop(uint8_t pkt[4]);
uint32_t midi_in_ui_dropped(void);

/* The held-step / delete state schwung's page_controller reads through
 * shadow_get_held_step & co. Same meaning as the shim's bytes. */
int  midi_in_held_step(void);
int  midi_in_held_step_is_hold(uint64_t now_ms);
int  midi_in_delete_held(void);

/* The test bus's INJECT_MIDI queue (testbus thread → audio thread). */
#define MIDI_IN_INJECT_CAP 256u
int  midi_in_inject_push(const uint8_t pkt[4]);   /* 0 = full */
int  midi_in_inject_pop(uint8_t pkt[4]);
uint32_t midi_in_inject_queued(void);

void midi_in_reset(void);   /* tests */

#endif
