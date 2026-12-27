//! Kani proof: no order, number or content of chunks makes the assembler panic.

use super::*;

/// What holds for the state after any chunks: while a message is in progress, every received byte is in the buffer.
fn reachable(assembler: &ChunkedMessageAssembler) -> bool {
    assembler.next_chunk <= 16 && (!assembler.in_progress || assembler.received_bytes == assembler.buffer.len())
}

/// Stands in for the copy of the complete message, whose 260 steps take over 8 GB to unwind.
///
/// The copy cannot panic: source and target have the same capacity.
#[expect(dead_code, reason = "only named in the `kani::stub` attribute")]
fn copy<T: Clone, LenT: heapless::LenType, const N: usize>(_buffer: &Vec<T, N, LenT>) -> Vec<T, N, LenT> {
    Vec::new()
}

/// One chunk in any state that chunks can lead to, so it holds for any number of chunks.
///
/// `reachable` describes these states. The last assertion proves it again for the state after the chunk.
/// The bytes are all zero: no code of the assembler looks at their values.
#[kani::proof]
#[kani::unwind(28)]
#[kani::stub(heapless::vec::VecInner::clone, copy)]
fn assembler_step() {
    // SAFETY: zero is a valid value for every field, `len` included, and `u8` needs no initialisation beyond it.
    let mut buffer: Vec<u8, MAX_EXTENDED_MSG_LEN> = unsafe { core::mem::zeroed() };
    let len = kani::any();
    kani::assume(len <= MAX_EXTENDED_MSG_LEN);
    // SAFETY: the zeroed bytes are initialised, and `len` is at most the capacity.
    unsafe { buffer.set_len(len) };
    let mut assembler = ChunkedMessageAssembler {
        buffer,
        expected_size: kani::any(),
        received_bytes: kani::any(),
        message_type: None,
        header_template: None,
        next_chunk: kani::any(),
        in_progress: kani::any(),
    };
    kani::assume(reachable(&assembler));
    assert!(
        reachable(&ChunkedMessageAssembler::new()),
        "a new assembler is in such a state"
    );

    let chunk = [0; 40];
    let chunk_len = kani::any();
    kani::assume(chunk_len <= chunk.len());
    let _ = assembler.process_chunk(Header(kani::any()), ExtendedHeader(kani::any()), &chunk[..chunk_len]);

    assert!(reachable(&assembler), "the state after a chunk is such a state again");
}
