//! #686: tool input/output recorded on OTel spans is capped at
//! `SPAN_VALUE_MAX_BYTES`. The cut must land on a UTF-8 char boundary — a
//! multi-byte char straddling it used to panic, and the release build's
//! `panic = "abort"` took the whole server down on every restart.

use super::*;
use crate::mcp_server::helpers::SPAN_VALUE_MAX_BYTES;

/// A string over the cap with `ch` starting at byte `start`, so it straddles
/// the old fixed cut at byte 8189.
fn straddling(ch: char, start: usize) -> String {
    let mut s = "a".repeat(start);
    s.push(ch);
    s.push_str(&"b".repeat(64));
    assert!(s.len() > SPAN_VALUE_MAX_BYTES);
    assert!(!s.is_char_boundary(SPAN_VALUE_MAX_BYTES - 3));
    s
}

#[test]
fn span_value_truncation_survives_two_byte_char_at_cut() {
    // '§' at bytes 8188..8190 — the first panic in the #686 log.
    let input = straddling('§', 8188);
    let total = input.len();
    let out = PkbSearchServer::truncate_span_value(input);
    assert!(out.len() <= SPAN_VALUE_MAX_BYTES);
    let parsed: serde_json::Value =
        serde_json::from_str(&out).expect("truncated span value must be valid JSON");
    assert_eq!(parsed["_truncated"], serde_json::json!(true));
    assert_eq!(parsed["total_bytes"], serde_json::json!(total));
    assert!(parsed["preview"].as_str().is_some());
}

#[test]
fn span_value_truncation_survives_three_byte_char_at_cut() {
    // '—' at bytes 8187..8190 — the second panic in the #686 log.
    let input = straddling('—', 8187);
    let total = input.len();
    let out = PkbSearchServer::truncate_span_value(input);
    assert!(out.len() <= SPAN_VALUE_MAX_BYTES);
    let parsed: serde_json::Value =
        serde_json::from_str(&out).expect("truncated span value must be valid JSON");
    assert_eq!(parsed["_truncated"], serde_json::json!(true));
    assert_eq!(parsed["total_bytes"], serde_json::json!(total));
    assert!(parsed["preview"].as_str().is_some());
}

#[test]
fn span_value_truncation_leaves_short_and_ascii_values_alone() {
    let short = "§—".repeat(10);
    assert_eq!(PkbSearchServer::truncate_span_value(short.clone()), short);

    let ascii = "x".repeat(SPAN_VALUE_MAX_BYTES + 100);
    let total = ascii.len();
    let out = PkbSearchServer::truncate_span_value(ascii);
    assert!(out.len() <= SPAN_VALUE_MAX_BYTES);
    let parsed: serde_json::Value =
        serde_json::from_str(&out).expect("truncated span value must be valid JSON");
    assert_eq!(parsed["_truncated"], serde_json::json!(true));
    assert_eq!(parsed["total_bytes"], serde_json::json!(total));
    let preview = parsed["preview"].as_str().expect("preview string");
    assert!(!preview.is_empty());
    assert!(preview.chars().all(|c| c == 'x'));
}

#[test]
fn span_value_truncation_json_with_quotes_stays_within_8192_bytes() {
    let payload = serde_json::json!({
        "items": (0..300).map(|i| format!("quote \"item\" \\ {i} — §")).collect::<Vec<_>>()
    })
    .to_string();
    let total = payload.len();
    assert!(total > SPAN_VALUE_MAX_BYTES);

    let out = PkbSearchServer::truncate_span_value(payload);
    assert!(
        out.len() <= SPAN_VALUE_MAX_BYTES,
        "wrapped JSON exceeded 8192 bytes: {}",
        out.len()
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&out).expect("wrapped payload must be valid JSON");
    assert_eq!(parsed["_truncated"], serde_json::json!(true));
    assert_eq!(parsed["total_bytes"], serde_json::json!(total));
    assert!(parsed["preview"].as_str().is_some());
}
