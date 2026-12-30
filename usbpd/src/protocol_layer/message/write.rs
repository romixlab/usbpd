//! Writing of frames.
//!
//! A frame is written into a `Vec` with a fixed capacity, which carries its length. What does not fit is a mistake of
//! this library or of its caller and panics: a truncated frame never goes out.

use heapless::{Vec, VecView};

/// Capacity for the frame of any [`Message`](super::Message).
const FRAME_SIZE_MAX: usize = crate::protocol_layer::MAX_MESSAGE_SIZE;

/// Append `bytes` to a frame.
///
/// # Panics
///
/// If the frame has no room for all of them.
pub(crate) fn put(frame: &mut VecView<u8>, bytes: &[u8]) {
    let written = frame.extend_from_slice(bytes);
    assert!(written.is_ok(), "the frame is longer than its buffer");
}

/// Append 32-bit data objects to a frame, little-endian (per PD 3.2 Sec. 6.2.1).
///
/// # Panics
///
/// If the frame has no room for all of them.
pub(crate) fn put_objects(frame: &mut VecView<u8>, objects: impl Iterator<Item = u32>) {
    for object in objects {
        put(frame, &object.to_le_bytes());
    }
}

/// Write a frame, or a part of one, to the start of `buffer`, and return the number of written bytes.
///
/// # Panics
///
/// If `buffer` is shorter than what is written.
pub(super) fn to_slice(buffer: &mut [u8], write: impl FnOnce(&mut VecView<u8>)) -> usize {
    let mut frame = Vec::<u8, FRAME_SIZE_MAX>::new();
    write(&mut frame);
    match buffer.get_mut(..frame.len()) {
        Some(target) => target.copy_from_slice(&frame),
        None => panic!("the buffer is shorter than the message"),
    }
    frame.len()
}

/// Write the bytes of one number to the start of `buffer`, and return their count.
///
/// # Panics
///
/// If `buffer` is shorter than `N`.
pub(super) fn array_to_slice<const N: usize>(buffer: &mut [u8], bytes: [u8; N]) -> usize {
    match buffer.first_chunk_mut() {
        Some(target) => *target = bytes,
        None => panic!("the buffer is shorter than the number"),
    }
    N
}
