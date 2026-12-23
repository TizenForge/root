use crate::agent::{Result, crypto_error};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// Encodes `bytes` as lowercase hexadecimal.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 15) as usize] as char);
    }
    output
}

/// Decodes lowercase hexadecimal of an even length.
pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut output = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let high = lower_hex(pair[0])?;
        let low = lower_hex(pair[1])?;
        output.push((high << 4) | low);
    }
    Some(output)
}

fn lower_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Encodes `data` as standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    BASE64.encode(data)
}

/// Decodes standard base64 with padding and gives `None` for invalid input.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    BASE64.decode(text).ok()
}

/// Gives the SHA-256 digest of `data` as lowercase hexadecimal.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex_encode(&digest)
}

/// Gives the HMAC-SHA256 tag of the concatenated `parts` with `key`.
pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> Result<[u8; 32]> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|error| crypto_error(format!("hmac key: {error}")))?;
    for part in parts {
        mac.update(part);
    }
    let output = mac.finalize().into_bytes();
    let mut result = [0u8; 32];
    result.copy_from_slice(&output);
    Ok(result)
}

/// True when `observed` is the HMAC-SHA256 tag of the concatenated `parts` with `key`.
pub fn verify_hmac_sha256(key: &[u8], parts: &[&[u8]], observed: &[u8]) -> bool {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else {
        return false;
    };
    for part in parts {
        mac.update(part);
    }
    mac.verify_slice(observed).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_base64_round_trip() {
        let bytes = [0u8, 1, 0x7f, 0x80, 0xff];
        assert_eq!(hex_encode(&bytes), "00017f80ff");
        assert_eq!(hex_decode("00017f80ff").unwrap(), bytes);
        assert_eq!(hex_decode("00017F80FF"), None);
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(
            base64_decode(&base64_encode(b"hello world")).unwrap(),
            b"hello world"
        );
        assert_eq!(base64_decode("not base64!"), None);
    }

    #[test]
    fn hmac_sha256_matches_the_rfc_vector() {
        let mac = hmac_sha256(b"Jefe", &[b"what do ya want for nothing?"]).unwrap();
        assert_eq!(
            hex_encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(verify_hmac_sha256(
            b"Jefe",
            &[b"what do ya want for nothing?"],
            &mac
        ));
        let mut wrong = mac;
        wrong[0] ^= 1;
        assert!(!verify_hmac_sha256(
            b"Jefe",
            &[b"what do ya want for nothing?"],
            &wrong
        ));
    }

    #[test]
    fn the_frame_mac_matches_vetro_and_the_agent() {
        let nonce: [u8; 32] = std::array::from_fn(|index| index as u8);
        let payload = "AUTH\t42\t0\t0\t0\t0\t3fffffffff\tVXNlcg==";
        let mac = hmac_sha256(&[7u8; 32], &[&nonce, b"\0", payload.as_bytes()]).unwrap();
        assert_eq!(
            hex_encode(&mac),
            "a83262f7b8f615035a81b4af07f39c57f3a5a21d6d90c6a94fbc5e1f55251302"
        );
    }
}
