//! A master's clock on USB-A, through the door movy-host uses (`on_midi`):
//! which bytes reach the sequencer, and which never reach a chain as a key.

use super::*;
use core::ffi::c_void;

fn send(inst: &mut Instance, bytes: &[u8], source: c_int) {
    unsafe { on_midi(inst as *mut Instance as *mut c_void, bytes.as_ptr(), bytes.len() as c_int, source) };
}

fn blocks(inst: &mut Instance, n: usize) {
    let mut audio = [0i16; 256];
    for _ in 0..n {
        audio.fill(0);
        inst.render(&mut audio);
    }
}

fn status(inst: &mut Instance) -> String {
    inst.get_param("status").unwrap()
}

/// One beat of a 120 BPM master: an `F8` about every seven blocks.
fn beat(inst: &mut Instance, source: c_int) {
    for _ in 0..24 {
        send(inst, &[0xF8], source);
        blocks(inst, 7);
    }
}

#[test]
fn sync_off_hears_no_clock_and_sync_on_follows_the_usb_a_master() {
    let mut inst = Instance::new();
    blocks(&mut inst, 2);
    send(&mut inst, &[0xFA], MOVE_MIDI_SOURCE_EXTERNAL);
    beat(&mut inst, MOVE_MIDI_SOURCE_EXTERNAL);
    let s = status(&mut inst);
    assert!(s.contains("play=0") && s.contains("ext=0"), "SYNC off: {s}");

    inst.set_param("sync", "1");
    // Move's own cable never carries a master: only EXTERNAL counts.
    send(&mut inst, &[0xFA], MOVE_MIDI_SOURCE_INTERNAL);
    beat(&mut inst, MOVE_MIDI_SOURCE_INTERNAL);
    let s = status(&mut inst);
    assert!(s.contains("play=0") && s.contains("ext=0"), "internal bytes: {s}");

    send(&mut inst, &[0xFA], MOVE_MIDI_SOURCE_EXTERNAL);
    blocks(&mut inst, 3);
    assert!(status(&mut inst).contains("play=0"), "Start alone plays nothing");
    beat(&mut inst, MOVE_MIDI_SOURCE_EXTERNAL);
    let s = status(&mut inst);
    assert!(s.contains("play=1") && s.contains("ext=1"), "following: {s}");

    send(&mut inst, &[0xFC], MOVE_MIDI_SOURCE_EXTERNAL);
    blocks(&mut inst, 1);
    let s = status(&mut inst);
    assert!(s.contains("play=0") && s.contains("ext=2"), "stopped, clock still there: {s}");

    inst.set_param("sync", "0");
    assert!(status(&mut inst).contains("ext=0"), "SYNC off forgets the clock");
}

#[test]
fn song_position_is_never_a_key() {
    // `F2 00 3C` has a data byte that reads as middle C. It must reach the
    // follower and stop there, whatever the keyboard route says.
    let mut inst = Instance::new();
    inst.set_param("sync", "1");
    inst.set_param("extmap", "0");
    blocks(&mut inst, 1);
    let before = inst.engine.status();
    send(&mut inst, &[0xF2, 0x00, 0x3C], MOVE_MIDI_SOURCE_EXTERNAL);
    send(&mut inst, &[0xF2, 0x00, 0x00], MOVE_MIDI_SOURCE_EXTERNAL);
    send(&mut inst, &[0xF2], MOVE_MIDI_SOURCE_EXTERNAL); // truncated: dropped
    send(&mut inst, &[0xFE], MOVE_MIDI_SOURCE_EXTERNAL);
    send(&mut inst, &[0xFF], MOVE_MIDI_SOURCE_EXTERNAL);
    assert!(inst.out.is_empty(), "nothing was queued for a chain: {:?}", inst.out.len());
    assert_eq!(inst.engine.status(), before, "and nothing moved");
}
