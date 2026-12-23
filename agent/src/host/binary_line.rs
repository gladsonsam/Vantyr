//! The IPC pipe's line for a binary frame (`IpcLine::WsBinaryB64`), built and read
//! without going through serde: these lines carry live video, and serde would copy
//! each frame's text once more and look at every character of it.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

const HEAD: &str = r#"{"type":"ws_binary_b64","data_b64":""#;
const TAIL: &str = r#""}"#;

/// The line for `bytes`, newline included.
pub fn encode(bytes: &[u8]) -> String {
    let base64_len = base64::encoded_len(bytes.len(), true).unwrap_or(0);
    let mut line = String::with_capacity(HEAD.len() + base64_len + TAIL.len() + 1);
    line.push_str(HEAD);
    STANDARD.encode_string(bytes, &mut line);
    line.push_str(TAIL);
    line.push('\n');
    line
}

/// The frame in `line` (without its newline). `None` for every other line, and for one
/// that spells the same JSON another way, which is left to serde.
pub fn decode(line: &[u8]) -> Option<Vec<u8>> {
    let base64 = line
        .strip_prefix(HEAD.as_bytes())?
        .strip_suffix(TAIL.as_bytes())?;
    STANDARD.decode(base64).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_the_json_other_versions_send_and_expect() {
        for bytes in [&b""[..], b"\0", b"H264 \xff\xfe", &[7; 5_000]] {
            let line = encode(bytes);
            let json = line.strip_suffix('\n').unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(json).unwrap(),
                serde_json::json!({"type": "ws_binary_b64", "data_b64": STANDARD.encode(bytes)})
            );
            assert_eq!(decode(json.as_bytes()).as_deref(), Some(bytes));
            assert_eq!(line.capacity(), line.len());
        }
    }

    #[test]
    fn other_lines_are_left_alone() {
        for line in [
            r#"{"type":"ws_text","text":"hello"}"#,
            r#"{"type":"config_changed"}"#,
            r#"{"data_b64":"AAAA","type":"ws_binary_b64"}"#,
            r#"{"type":"ws_binary_b64","data_b64": "AAAA"}"#,
            r#"{"type":"ws_binary_b64","data_b64":"AAAA""#,
        ] {
            assert_eq!(decode(line.as_bytes()), None);
        }
    }
}
