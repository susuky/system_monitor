//! Read configured memory transfer rates from a raw SMBIOS table.

use std::collections::BTreeSet;

pub fn memory_speeds(table: &[u8]) -> Vec<u32> {
    let mut speeds = BTreeSet::new();
    let mut offset = 0usize;
    while offset + 4 <= table.len() {
        let kind = table[offset];
        let length = table[offset + 1] as usize;
        let end = offset + length;
        if kind == 127 || length < 4 || end > table.len() {
            break;
        }
        let Some(rel_end) = table[end..].windows(2).position(|w| w == [0, 0]) else {
            break;
        };
        let strings_end = end + rel_end;
        if kind == 17 && length >= 0x22 {
            let size = u16::from_le_bytes([table[offset + 0x0C], table[offset + 0x0D]]);
            let mut speed = u16::from_le_bytes([table[offset + 0x20], table[offset + 0x21]]) as u32;
            if speed == 0xFFFF {
                speed = if length >= 0x5C {
                    u32::from_le_bytes([
                        table[offset + 0x58],
                        table[offset + 0x59],
                        table[offset + 0x5A],
                        table[offset + 0x5B],
                    ]) & 0x7FFF_FFFF
                } else {
                    0
                };
            }
            if size != 0 && speed != 0 {
                speeds.insert(speed);
            }
        }
        offset = strings_end + 2;
    }
    speeds.into_iter().collect()
}
