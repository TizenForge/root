//! The fallback boot hook used when the TV has no saved vendor backup.

/// A minimal AWK hook that repeats the vendor `/proc/target_version` write without the TizenForge root service.
pub const HOOK: &str = r#"#!/usr/bin/awk -f
BEGIN {
  repo = ""; model = "";
  while ((getline l < "/etc/prd_info.ini") > 0) {
    if (l ~ /^Build=/) { split(l, a, "="); v = a[2]; sub(/;.*/, "", v); repo = v }
    if (l ~ /^Model=/) { split(l, a, "="); v = a[2]; sub(/;.*/, "", v); model = v }
  }
  close("/etc/prd_info.ini");
  if (repo != "" && model != "") {
    printf "__%s__%s\n", repo, model > "/proc/target_version";
    close("/proc/target_version");
  }
  exit 0
}"#;

/// Encodes bytes as standard base64.
pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// The base64 text of the fallback hook.
pub fn encoded_hook() -> String {
    base64_encode(HOOK.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fallback_hook_writes_target_version() {
        assert!(HOOK.starts_with("#!/usr/bin/awk -f\n"));
        assert!(HOOK.contains("/etc/prd_info.ini"));
        assert!(HOOK.contains("/proc/target_version"));
        assert!(!HOOK.contains("TIZENFORGE-ROOT-HOOK"));
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
    }
}
