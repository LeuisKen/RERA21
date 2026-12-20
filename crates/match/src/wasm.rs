//! Single synchronous call per instance. Rust owns the fixed exchange buffer.
//! The host writes into it between calls and reads the result
//! using the returned byte count. No host address is ever dereferenced by Rust.
use super::battle::{BattleResponse, BattleSession};
use super::clock::BattleClock;
use super::{MAX_INPUT, Report, launch, list_profiles};
use std::cell::RefCell;

/// Separate battle exchange for v2 snapshots (up to 2048×2048).
const BATTLE_CAPACITY_V2: usize = 4 * 1024 * 1024;

thread_local! {
    static BUFFER: RefCell<[u8; MAX_INPUT]> = const { RefCell::new([0; MAX_INPUT]) };
    static BATTLE_BUFFER_V2: RefCell<Option<Box<[u8]>>> = const { RefCell::new(None) };
    static BATTLE: RefCell<BattleSession> = RefCell::new(BattleSession::new());
    static CLOCK: RefCell<BattleClock> = RefCell::new(BattleClock::default());
}

fn battle_buffer_v2_bytes(slot: &mut Option<Box<[u8]>>) -> &mut [u8] {
    slot.get_or_insert_with(|| vec![0u8; BATTLE_CAPACITY_V2].into_boxed_slice())
}

// SAFETY: the cdylib reserves this unique name, and the buffer never moves.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_buffer_v1")]
pub extern "C" fn buffer() -> *mut u8 {
    BUFFER.with_borrow_mut(|bytes| bytes.as_mut_ptr())
}

// SAFETY: the cdylib owns this name. Input length is checked before slicing.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_launch_v1")]
pub extern "C" fn run(len: u32, check_only: u32) -> u32 {
    BUFFER.with_borrow_mut(|bytes| {
        let reply = match bytes.get(..len as usize) {
            Some(input) => launch(input, check_only != 0),
            None => Report::error(2, "input_too_large", None),
        };
        write_response(bytes, &reply)
    })
}

// SAFETY: this unique export writes only to the instance's owned buffer.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_profiles_v1")]
pub extern "C" fn profiles() -> u32 {
    BUFFER.with_borrow_mut(|bytes| write_response(bytes, &list_profiles()))
}

// SAFETY: same owned buffer as launch/profiles; one BattleSession per instance.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_battle_v1")]
pub extern "C" fn battle(len: u32) -> u32 {
    BATTLE.with(|session| {
        BUFFER.with_borrow_mut(|bytes| {
            let reply = match bytes.get(..len as usize) {
                Some(input) => {
                    let mut session = session.borrow_mut();
                    let response = session.handle(input);
                    session.finish_pulses();
                    response
                }
                None => BattleResponse::error("input_too_large"),
            };
            write_response(bytes, &reply)
        })
    })
}

/// A snapshot can be fetched multiple times before the host presents it.
// SAFETY: only advances the current instance's presentation cursor.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_battle_ack_cues_v1")]
pub extern "C" fn battle_ack_cues(through: u32) {
    BATTLE.with_borrow_mut(|session| session.acknowledge_cues(through));
}

// SAFETY: lazy heap slab; pointer stays fixed for the instance lifetime.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_battle_buffer_v2")]
pub extern "C" fn battle_buffer_v2() -> *mut u8 {
    BATTLE_BUFFER_V2.with_borrow_mut(|slot| battle_buffer_v2_bytes(slot).as_mut_ptr())
}

// SAFETY: capacity is a fixed compile-time constant exposed to the host.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_battle_capacity_v2")]
pub extern "C" fn battle_capacity_v2() -> u32 {
    BATTLE_CAPACITY_V2 as u32
}

// SAFETY: uses the dedicated v2 slab; length checked before slicing; JSON written in place.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_battle_v2")]
pub extern "C" fn battle_v2(len: u32) -> u32 {
    BATTLE.with(|session| {
        BATTLE_BUFFER_V2.with_borrow_mut(|slot| {
            let bytes = battle_buffer_v2_bytes(slot);
            let reply = match bytes.get(..len as usize) {
                Some(input) => {
                    let mut session = session.borrow_mut();
                    let response = session.handle(input);
                    session.finish_pulses();
                    response
                }
                None => BattleResponse::error("input_too_large"),
            };
            write_battle_v2(bytes, &reply)
        })
    })
}

// SAFETY: the cdylib reserves this unique name; one BattleClock per instance.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_clock_set_speed_v1")]
pub extern "C" fn clock_set_speed(level: f64) {
    CLOCK.with(|clock| clock.borrow_mut().set_speed(level));
}

// SAFETY: unique export; returns the clamped playback level.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_clock_speed_v1")]
pub extern "C" fn clock_speed() -> u32 {
    CLOCK.with(|clock| clock.borrow().speed())
}

// SAFETY: unique export; Hz from the fixed speed table.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_clock_hz_v1")]
pub extern "C" fn clock_hz() -> u32 {
    CLOCK.with(|clock| clock.borrow().hz())
}

// SAFETY: unique export; clears remainder only; no buffer writes.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_clock_reset_v1")]
pub extern "C" fn clock_reset() {
    CLOCK.with(|clock| clock.borrow_mut().reset());
}

// SAFETY: unique export; fractional remainder in 0..1.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_clock_alpha_v1")]
pub extern "C" fn clock_alpha() -> f64 {
    CLOCK.with(|clock| clock.borrow().alpha())
}

// SAFETY: unique export; nonzero running/fast mean true; delegates to BattleClock.
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_clock_advance_v1")]
pub extern "C" fn clock_advance(delta_ms: f64, running: u32, fast: u32) -> u32 {
    CLOCK.with(|clock| {
        clock
            .borrow_mut()
            .advance(delta_ms, running != 0, fast != 0)
    })
}

fn write_response(bytes: &mut [u8; MAX_INPUT], reply: &impl serde::Serialize) -> u32 {
    bytes.fill(0);
    let mut output = &mut bytes[..];
    if serde_json::to_writer(&mut output, reply).is_err() {
        return 0;
    }
    (MAX_INPUT - output.len()) as u32
}

/// Write UTF-8 JSON into the leading slice only; do not clear the whole 4 MiB slab.
fn write_battle_v2(bytes: &mut [u8], reply: &impl serde::Serialize) -> u32 {
    let capacity = bytes.len();
    let mut output = &mut bytes[..];
    if serde_json::to_writer(&mut output, reply).is_err() {
        return 0;
    }
    (capacity - output.len()) as u32
}
