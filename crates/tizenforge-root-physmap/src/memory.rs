//! RAM ranges from the kernel command line and the device tree.

use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemRange {
    pub start: u32,
    pub end: u32,
}

/// Parses `mem=<size>M@<base>M` tokens from the kernel command line.
pub(crate) fn parse_mem_tokens(bootargs: &str) -> Option<(Vec<MemRange>, u32)> {
    if bootargs.is_empty() {
        return None;
    }
    let mut ranges = Vec::new();
    let mut best_base = u64::MAX;
    let mut any = false;
    for raw in bootargs.split(' ') {
        let token = raw.trim();
        let Some(rest) = token.strip_prefix("mem=") else {
            continue;
        };
        let Some(at) = rest.find('@') else {
            continue;
        };
        if at == 0 {
            continue;
        }
        let size_text = &rest[..at];
        let base_text = &rest[at + 1..];
        let Some(size_digits) = size_text.strip_suffix('M') else {
            continue;
        };
        let Some(base_digits) = base_text.strip_suffix('M') else {
            continue;
        };
        let Ok(size_mb) = size_digits.parse::<u64>() else {
            continue;
        };
        let Ok(base_mb) = base_digits.parse::<u64>() else {
            continue;
        };
        let base = base_mb * 1024 * 1024;
        let size = size_mb * 1024 * 1024;
        if base > 0xffff_ffff {
            continue;
        }
        ranges.push(MemRange {
            start: base as u32,
            end: base.saturating_add(size).min(0x1_0000_0000) as u32,
        });
        if base < best_base {
            best_base = base;
        }
        any = true;
    }
    if !any {
        return None;
    }
    Some((ranges, best_base as u32))
}

/// Converts `memory*` device-tree `reg` data into RAM ranges.
pub(crate) fn parse_dtb_reg(bytes: &[u8]) -> Vec<MemRange> {
    let mut ranges = Vec::new();
    let mut offset = 0;
    while offset + 16 <= bytes.len() {
        let base = read_be64(bytes, offset);
        let size = read_be64(bytes, offset + 8);
        offset += 16;
        if base >= 0x1_0000_0000 || size == 0 {
            continue;
        }
        let start = base as u32;
        let end = base.saturating_add(size).min(0x1_0000_0000) as u32;
        if end <= start {
            continue;
        }
        let range = MemRange { start, end };
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }
    ranges
}

fn read_be64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = 0u64;
    for byte in &bytes[offset..offset + 8] {
        value = (value << 8) | u64::from(*byte);
    }
    value
}

/// Reads the kernel command line from the device tree or `/proc/cmdline`.
pub(crate) fn read_bootargs() -> String {
    for path in [
        "/proc/device-tree/chosen/bootargs",
        "/sys/firmware/devicetree/base/chosen/bootargs",
        "/proc/cmdline",
    ] {
        let Ok(bytes) = fs::read(path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        if !text.is_empty() {
            return text
                .trim_end_matches(['\0', '\n', '\r', ' ', '\t'])
                .to_string();
        }
    }
    String::new()
}

/// Reads the RAM ranges from `memory*` nodes in the device tree.
pub(crate) fn read_dtb_memory() -> Option<(Vec<MemRange>, u32)> {
    let mut ranges = Vec::new();
    let mut first_start = 0u32;
    let mut any = false;
    let mut best = u64::MAX;
    for root in ["/proc/device-tree", "/sys/firmware/devicetree/base"] {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with("memory") {
                continue;
            }
            let directory = entry.path();
            if !directory.is_dir() {
                continue;
            }
            let Ok(bytes) = fs::read(directory.join("reg")) else {
                continue;
            };
            for range in parse_dtb_reg(&bytes) {
                if !ranges.contains(&range) {
                    ranges.push(range);
                }
                if u64::from(range.start) < best {
                    best = u64::from(range.start);
                    first_start = range.start;
                }
                any = true;
            }
        }
        if any {
            break;
        }
    }
    if any {
        Some((ranges, first_start))
    } else {
        None
    }
}

/// Returns true when `[phys, phys + len)` is inside one declared RAM range.
pub(crate) fn inside_ram(ranges: &[MemRange], have_mem: bool, phys: u32, len: u32) -> bool {
    if !have_mem {
        return true;
    }
    let start = u64::from(phys);
    let end = start + u64::from(len);
    if end > 0x1_0000_0000 {
        return false;
    }
    ranges
        .iter()
        .any(|range| start >= u64::from(range.start) && end <= u64::from(range.end))
}

/// The first page the task walk reads after the kernel image page.
pub(crate) fn walk_second_page(base_page: u32) -> u32 {
    base_page.wrapping_add(0x16000)
}

/// Builds the physical address candidates in the same order as Vetro.
pub(crate) fn candidate_addresses(ranges: &[MemRange], have_mem: bool) -> Vec<u32> {
    let mut candidates: Vec<u32> = Vec::new();
    if have_mem {
        for range in ranges {
            let start = range.start & 0xffff_f000;
            if !candidates.contains(&start) {
                candidates.push(start);
            }
            let next = range.start.wrapping_add(0x8000) & 0xffff_f000;
            if !candidates.contains(&next) {
                candidates.push(next);
            }
        }
    }
    for candidate in [
        0x0300_8000u32,
        0x0200_8000u32,
        0x0400_8000u32,
        0x4000_0000u32,
        0x4000_8000u32,
        0x2000_8000u32,
        0x8000_8000u32,
    ] {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_tokens_parse_size_and_base() {
        let (ranges, first) =
            parse_mem_tokens("root=/dev/x mem=1024M@256M mem=512M@128M quiet").unwrap();
        assert_eq!(
            ranges,
            vec![
                MemRange {
                    start: 0x1000_0000,
                    end: 0x5000_0000
                },
                MemRange {
                    start: 0x0800_0000,
                    end: 0x2800_0000
                }
            ]
        );
        assert_eq!(first, 0x0800_0000);
        assert_eq!(parse_mem_tokens("mem=1024M"), None);
        assert_eq!(parse_mem_tokens("mem=1024K@256M"), None);
        assert_eq!(parse_mem_tokens(""), None);
    }

    #[test]
    fn dtb_reg_parses_big_endian_pairs() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0x2000_0000u64.to_be_bytes());
        bytes.extend_from_slice(&0x4000_0000u64.to_be_bytes());
        bytes.extend_from_slice(&0x2000_0000u64.to_be_bytes());
        bytes.extend_from_slice(&0x4000_0000u64.to_be_bytes());
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&0u64.to_be_bytes());
        assert_eq!(
            parse_dtb_reg(&bytes),
            vec![MemRange {
                start: 0x2000_0000,
                end: 0x6000_0000
            }]
        );
    }

    #[test]
    fn ram_checks_cover_the_whole_range() {
        let ranges = vec![MemRange {
            start: 0x2000_0000,
            end: 0x4000_0000,
        }];
        assert!(inside_ram(&ranges, true, 0x2000_0000, 0x1000));
        assert!(inside_ram(&ranges, true, 0x3fff_f000, 0x1000));
        assert!(!inside_ram(&ranges, true, 0x3fff_f800, 0x1000));
        assert!(!inside_ram(&ranges, true, 0x1fff_f000, 0x1000));
        assert!(inside_ram(&ranges, false, 0x1234_5000, 0x1000));
    }

    #[test]
    fn candidates_put_ram_edges_first_and_skip_duplicates() {
        let ranges = vec![MemRange {
            start: 0x2000_0000,
            end: 0x4000_0000,
        }];
        let candidates = candidate_addresses(&ranges, true);
        assert_eq!(&candidates[..3], &[0x2000_0000, 0x2000_8000, 0x0300_8000]);
        let mut sorted = candidates.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), candidates.len());
        let no_mem = candidate_addresses(&ranges, false);
        assert_eq!(no_mem.first(), Some(&0x0300_8000));
        assert!(!no_mem.contains(&0x2000_0000));
    }

    #[test]
    fn second_page_is_relative_to_the_image_hit() {
        assert_eq!(walk_second_page(0x2000_8000), 0x2001_e000);
    }
}
