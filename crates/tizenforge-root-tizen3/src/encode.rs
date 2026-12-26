//! Base64, MD5 and chunk helpers for the appcmd file transfer.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes `data` as standard base64 with `=` padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(*chunk.get(1).unwrap_or(&0));
        let third = u32::from(*chunk.get(2).unwrap_or(&0));
        let bits = (first << 16) | (second << 8) | third;
        out.push(char::from(ALPHABET[((bits >> 18) & 63) as usize]));
        out.push(char::from(ALPHABET[((bits >> 12) & 63) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(ALPHABET[((bits >> 6) & 63) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(ALPHABET[(bits & 63) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

/// Decodes standard base64 text. Whitespace is ignored.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut symbols = Vec::with_capacity(text.len());
    let mut padding = false;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding = true;
            symbols.push(64);
            continue;
        }
        if padding {
            return Err("base64 has data after the padding".to_string());
        }
        let Some(value) = decode_char(byte) else {
            return Err(format!("invalid base64 character: {}", char::from(byte)));
        };
        symbols.push(value);
    }
    if symbols.len() % 4 != 0 {
        return Err("base64 length is not a multiple of 4".to_string());
    }
    let mut output = Vec::with_capacity(symbols.len() / 4 * 3);
    for chunk in symbols.as_chunks::<4>().0 {
        let pad = chunk.iter().filter(|&&value| value == 64).count();
        if pad > 2 {
            return Err("base64 has too much padding".to_string());
        }
        if pad > 0 && chunk[..4 - pad].contains(&64) {
            return Err("base64 has invalid padding".to_string());
        }
        let first = u32::from(chunk[0]);
        let second = u32::from(chunk[1]);
        let third = u32::from(if chunk[2] == 64 { 0 } else { chunk[2] });
        let fourth = u32::from(if chunk[3] == 64 { 0 } else { chunk[3] });
        let bits = (first << 18) | (second << 12) | (third << 6) | fourth;
        output.push((bits >> 16) as u8);
        if pad < 2 {
            output.push((bits >> 8) as u8);
        }
        if pad < 1 {
            output.push(bits as u8);
        }
    }
    Ok(output)
}

fn decode_char(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Gives the decoded byte length of a base64 chunk slice.
pub(crate) fn chunk_decoded_len(chunk: &str) -> usize {
    let pad = if chunk.ends_with("==") {
        2
    } else if chunk.ends_with('=') {
        1
    } else {
        0
    };
    chunk.len() * 3 / 4 - pad
}

/// Splits the base64 text of `data` into slices of `chunk_chars` characters.
pub(crate) fn encoded_chunks(data: &[u8], chunk_chars: usize) -> Vec<String> {
    let encoded = base64_encode(data);
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < encoded.len() {
        let end = (start + chunk_chars).min(encoded.len());
        chunks.push(encoded[start..end].to_string());
        start = end;
    }
    chunks
}

/// Formats `value` in base 36 with lowercase digits.
pub(crate) fn base36(mut value: u128) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_string();
    }
    let mut digits = Vec::new();
    while value > 0 {
        digits.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    digits.reverse();
    String::from_utf8(digits).expect("base36 digits are ASCII")
}

/// Gives the lowercase hex MD5 digest of `data`.
pub(crate) fn md5_hex(data: &[u8]) -> String {
    let digest = md5(data);
    let mut hex = String::with_capacity(32);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn md5(data: &[u8]) -> [u8; 16] {
    const SHIFT: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const TABLE: [u32; 64] = [
        0xd76a_a478,
        0xe8c7_b756,
        0x2420_70db,
        0xc1bd_ceee,
        0xf57c_0faf,
        0x4787_c62a,
        0xa830_4613,
        0xfd46_9501,
        0x6980_98d8,
        0x8b44_f7af,
        0xffff_5bb1,
        0x895c_d7be,
        0x6b90_1122,
        0xfd98_7193,
        0xa679_438e,
        0x49b4_0821,
        0xf61e_2562,
        0xc040_b340,
        0x265e_5a51,
        0xe9b6_c7aa,
        0xd62f_105d,
        0x0244_1453,
        0xd8a1_e681,
        0xe7d3_fbc8,
        0x21e1_cde6,
        0xc337_07d6,
        0xf4d5_0d87,
        0x455a_14ed,
        0xa9e3_e905,
        0xfcef_a3f8,
        0x676f_02d9,
        0x8d2a_4c8a,
        0xfffa_3942,
        0x8771_f681,
        0x6d9d_6122,
        0xfde5_380c,
        0xa4be_ea44,
        0x4bde_cfa9,
        0xf6bb_4b60,
        0xbebf_bc70,
        0x289b_7ec6,
        0xeaa1_27fa,
        0xd4ef_3085,
        0x0488_1d05,
        0xd9d4_d039,
        0xe6db_99e5,
        0x1fa2_7cf8,
        0xc4ac_5665,
        0xf429_2244,
        0x432a_ff97,
        0xab94_23a7,
        0xfc93_a039,
        0x655b_59c3,
        0x8f0c_cc92,
        0xffef_f47d,
        0x8584_5dd1,
        0x6fa8_7e4f,
        0xfe2c_e6e0,
        0xa301_4314,
        0x4e08_11a1,
        0xf753_7e82,
        0xbd3a_f235,
        0x2ad7_d2bb,
        0xeb86_d391,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());
    let mut first = 0x6745_2301u32;
    let mut second = 0xefcd_ab89u32;
    let mut third = 0x98ba_dcfeu32;
    let mut fourth = 0x1032_5476u32;
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (index, word) in block.as_chunks::<4>().0.iter().enumerate() {
            words[index] = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (first, second, third, fourth);
        for index in 0..64 {
            let (f, g) = match index {
                0..=15 => ((b & c) | (!b & d), index),
                16..=31 => ((d & b) | (!d & c), (5 * index + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * index + 5) % 16),
                _ => (c ^ (b | !d), (7 * index) % 16),
            };
            let previous = d;
            d = c;
            c = b;
            let sum = a
                .wrapping_add(f)
                .wrapping_add(TABLE[index])
                .wrapping_add(words[g]);
            b = b.wrapping_add(sum.rotate_left(SHIFT[index]));
            a = previous;
        }
        first = first.wrapping_add(a);
        second = second.wrapping_add(b);
        third = third.wrapping_add(c);
        fourth = fourth.wrapping_add(d);
    }
    let mut digest = [0u8; 16];
    for (index, word) in [first, second, third, fourth].into_iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (plain, encoded) in cases {
            assert_eq!(base64_encode(plain.as_bytes()), encoded);
            assert_eq!(base64_decode(encoded).unwrap(), plain.as_bytes());
        }
    }

    #[test]
    fn base64_round_trips_binary_and_ignores_whitespace() {
        let bytes: Vec<u8> = (0..=255u8).collect();
        let encoded = base64_encode(&bytes);
        assert_eq!(base64_decode(&encoded).unwrap(), bytes);
        let wrapped = encoded
            .as_bytes()
            .chunks(16)
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect::<Vec<_>>()
            .join("\r\n");
        assert_eq!(base64_decode(&wrapped).unwrap(), bytes);
    }

    #[test]
    fn base64_rejects_bad_input() {
        assert!(base64_decode("A").is_err());
        assert!(base64_decode("****").is_err());
        assert!(base64_decode("AB=C").is_err());
        assert!(base64_decode("A===").is_err());
        assert!(base64_decode("AA=A").is_err());
    }

    #[test]
    fn chunks_are_bounded_and_independent() {
        let data: Vec<u8> = (0..10_000u32).map(|value| value as u8).collect();
        let chunks = encoded_chunks(&data, 3500);
        assert_eq!(chunks.len(), base64_encode(&data).len().div_ceil(3500));
        let mut rebuilt = Vec::new();
        for (index, chunk) in chunks.iter().enumerate() {
            assert!(chunk.len() <= 3500, "chunk {index} is too long");
            if index + 1 < chunks.len() {
                assert_eq!(chunk.len(), 3500);
                assert!(!chunk.ends_with('='));
            }
            let decoded = base64_decode(chunk).unwrap();
            assert_eq!(decoded.len(), chunk_decoded_len(chunk));
            rebuilt.extend_from_slice(&decoded);
        }
        assert_eq!(rebuilt, data);
    }

    #[test]
    fn chunk_sizes_handle_padding() {
        for length in 0..=32usize {
            let data: Vec<u8> = (0..length as u8).collect();
            let chunks = encoded_chunks(&data, 3500);
            let total: usize = chunks.iter().map(|chunk| chunk_decoded_len(chunk)).sum();
            assert_eq!(total, length);
        }
    }

    #[test]
    fn md5_matches_the_rfc_vectors() {
        let cases = [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(md5_hex(input.as_bytes()), expected, "input {input:?}");
        }
    }

    #[test]
    fn base36_and_hex_are_stable() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
        assert_eq!(base36(1234), "ya");
    }
}
