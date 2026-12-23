use crate::agent::{Result, frame_error, hex_decode, hex_encode, hmac_sha256, verify_hmac_sha256};

/// Builds one authenticated frame line from `payload`, with the trailing newline.
pub fn encode_frame(payload: &str, secret: &[u8], nonce: &[u8]) -> Result<Vec<u8>> {
    let mac = hmac_sha256(secret, &[nonce, b"\0", payload.as_bytes()])?;
    let mut line = Vec::with_capacity(payload.len() + 66);
    line.extend_from_slice(payload.as_bytes());
    line.push(b'\t');
    line.extend_from_slice(hex_encode(&mac).as_bytes());
    line.push(b'\n');
    Ok(line)
}

/// Verifies one frame line without its trailing newline and returns the payload.
pub fn verify_frame(line: &[u8], secret: &[u8], nonce: &[u8]) -> Result<String> {
    let text =
        std::str::from_utf8(line).map_err(|_| frame_error("root agent sent a non-UTF-8 frame"))?;
    let separator = text
        .rfind('\t')
        .ok_or_else(|| frame_error("root agent frame has no authenticator"))?;
    let payload = &text[..separator];
    let observed = &text[separator + 1..];
    if observed.len() != 64 {
        return Err(frame_error("root agent frame has an invalid authenticator"));
    }
    let observed = hex_decode(observed)
        .ok_or_else(|| frame_error("root agent frame has an invalid authenticator"))?;
    if !verify_hmac_sha256(secret, &[nonce, b"\0", payload.as_bytes()], &observed) {
        return Err(frame_error("root agent frame failed authentication"));
    }
    Ok(payload.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_reject_tampering_and_bad_hex() {
        let secret = [7u8; 32];
        let nonce = [9u8; 32];
        let mac = hmac_sha256(&secret, &[&nonce, b"\0", b"AUTH\t1"]).unwrap();
        let line = format!("AUTH\t1\t{}", hex_encode(&mac));
        assert_eq!(
            verify_frame(line.as_bytes(), &secret, &nonce).unwrap(),
            "AUTH\t1"
        );
        let mut tampered = line.clone().into_bytes();
        tampered[6] ^= 1;
        assert!(verify_frame(&tampered, &secret, &nonce).is_err());
        let uppercase = format!("AUTH\t1\t{}", hex_encode(&mac).to_uppercase());
        assert!(verify_frame(uppercase.as_bytes(), &secret, &nonce).is_err());
        assert!(verify_frame(b"no separator", &secret, &nonce).is_err());
    }

    #[test]
    fn encoded_frames_round_trip() {
        let secret = [7u8; 32];
        let nonce = [9u8; 32];
        let line = encode_frame("PING\t1", &secret, &nonce).unwrap();
        assert_eq!(line.last(), Some(&b'\n'));
        assert_eq!(
            verify_frame(&line[..line.len() - 1], &secret, &nonce).unwrap(),
            "PING\t1"
        );
    }
}
