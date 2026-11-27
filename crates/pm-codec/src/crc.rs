//! CRC32C detects damage to a frame without a runtime dependency.
//! Every input has a digest, including empty input. We rejected a runtime-built
//! table to avoid initialization dependencies and a bitwise loop to save eight polynomial steps per byte.

const fn entry(mut state: u32) -> u32 {
    let mut bits = 8u8;
    while bits > 0 {
        state = (state >> 1) ^ if state & 1 == 0 { 0 } else { 0x82f63b78 };
        bits = bits.saturating_sub(1);
    }
    state
}

const fn table() -> [u32; 256] {
    let mut entries = [0; 256];
    let mut slot = 0u32;
    let mut remaining = entries.as_mut_slice();
    while let Some((value, rest)) = remaining.split_first_mut() {
        *value = entry(slot);
        remaining = rest;
        slot = slot.saturating_add(1);
    }
    entries
}

const TABLE: [u32; 256] = table();

/// Pass zero for a new digest or the previous return value to continue.
/// Complement init to recover the internal state, then complement the final
/// state on return. An empty slice therefore returns init unchanged.
pub fn crc32c(init: u32, bytes: &[u8]) -> u32 {
    let mut state = !init;
    for &byte in bytes {
        let [low, ..] = state.to_le_bytes();
        let slot = low ^ byte;
        // A byte fits the 256-entry table. The fallback computes the same entry.
        let value = TABLE
            .get(usize::from(slot))
            .copied()
            .unwrap_or_else(|| entry(u32::from(slot)));
        state = (state >> 8) ^ value;
    }
    !state
}
