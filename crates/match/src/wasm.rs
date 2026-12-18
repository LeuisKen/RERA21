//! Single synchronous call per instance. Rust owns the fixed exchange buffer.
//! The host writes into it between calls and reads the result
//! using the returned byte count. No host address is ever dereferenced by Rust.
use super::{MAX_INPUT, Report, launch, list_profiles};
use std::cell::RefCell;

thread_local! {
    static BUFFER: RefCell<[u8; MAX_INPUT]> = const { RefCell::new([0; MAX_INPUT]) };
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

fn write_response(bytes: &mut [u8; MAX_INPUT], reply: &impl serde::Serialize) -> u32 {
    bytes.fill(0);
    let mut output = &mut bytes[..];
    if serde_json::to_writer(&mut output, reply).is_err() {
        return 0;
    }
    (MAX_INPUT - output.len()) as u32
}
