// Pure framing protocol: never place a >64 KiB line on Noctalia runStream.
use serde_json::{Value, json};

pub const DEFAULT_LIMIT_BYTES: usize = 24_000;
pub const MAX_MESSAGE_BYTES: usize = 1_048_576;
pub const CHUNK_CHARS: usize = 5_000;

pub fn encode_packets(message: &Value, limit: usize) -> Result<Vec<String>, &'static str> {
    let text = serde_json::to_string(message).map_err(|_| "failed to encode packet")?;
    if text.len() > MAX_MESSAGE_BYTES {
        return Err("transport message too large");
    }
    if text.len() <= limit {
        return Ok(vec![text]);
    }
    let instance = message
        .get("instance")
        .and_then(Value::as_str)
        .unwrap_or("");
    let packet_id = message
        .get("packetId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut chunks = Vec::new();
    let mut part = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        part.push(ch);
        count += 1;
        if count >= CHUNK_CHARS {
            chunks.push(part);
            part = String::new();
            count = 0;
        }
    }
    if !part.is_empty() {
        chunks.push(part);
    }
    let total = chunks.len();
    if total > 128 {
        return Err("transport message exceeds fragment limit");
    }
    let mut out = Vec::with_capacity(total);
    for (index, piece) in chunks.into_iter().enumerate() {
        let frame = json!({
            "protocol": 1,
            "instance": instance,
            "chunk": packet_id,
            "part": index + 1,
            "parts": total,
            "text": piece,
        });
        out.push(serde_json::to_string(&frame).map_err(|_| "failed to encode chunk")?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_packet_stays_single_line() {
        let msg = json!({"protocol": 1, "instance": "i1", "packetId": "1", "action": "flush"});
        let frames = encode_packets(&msg, DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(frames.len(), 1);
        let parsed: Value = serde_json::from_str(&frames[0]).unwrap();
        assert_eq!(parsed["action"], "flush");
    }

    #[test]
    fn large_unicode_packet_reassembles_losslessly() {
        let body = "便签🌟".repeat(8_000); // >64 KiB UTF-8, valid scalar boundaries
        let msg = json!({
            "protocol": 1,
            "instance": "inst-1",
            "packetId": "42",
            "action": "note-edit",
            "body": body,
        });
        let frames = encode_packets(&msg, DEFAULT_LIMIT_BYTES).unwrap();
        assert!(frames.len() > 1);
        let mut joined = String::new();
        for (idx, frame) in frames.iter().enumerate() {
            assert!(frame.len() <= 65_536);
            let parsed: Value = serde_json::from_str(frame).unwrap();
            assert_eq!(parsed["protocol"], 1);
            assert_eq!(parsed["instance"], "inst-1");
            assert_eq!(parsed["chunk"], "42");
            assert_eq!(parsed["part"], idx + 1);
            assert_eq!(parsed["parts"], frames.len());
            joined.push_str(parsed["text"].as_str().unwrap());
        }
        let roundtrip: Value = serde_json::from_str(&joined).unwrap();
        assert_eq!(roundtrip["body"], body);
    }

    #[test]
    fn oversize_packet_is_rejected() {
        let body = "a".repeat(MAX_MESSAGE_BYTES + 10);
        let msg = json!({"protocol": 1, "instance": "i1", "packetId": "1", "body": body});
        assert!(encode_packets(&msg, DEFAULT_LIMIT_BYTES).is_err());
    }
}
