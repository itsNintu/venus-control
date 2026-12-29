//! Settings messages as the camera frames them: JSON cut into numbered
//! reports which share a token.

use crate::json::{self, Q};
use serde_json::{Value, json};

pub const REPORT_SIZE: usize = 1024;
pub const HEADER_SIZE: usize = 10;
pub const PAYLOAD: usize = REPORT_SIZE - HEADER_SIZE;
pub const MAX_FRAGMENTS: usize = 32;
pub const SET: i32 = 0;
pub const GET: i32 = 1;
pub const REPLY: i32 = 2;

/// The reports for one message. Nothing for an empty or oversized one.
pub fn encode(kind: i32, id: i32, data: &[Value], token: u32) -> Vec<Vec<u8>> {
    let bytes = json::compact(&json!({"id": id, "type": kind, "data": data})).into_bytes();
    if bytes.len() > MAX_FRAGMENTS * PAYLOAD || data.is_empty() {
        return Vec::new();
    }
    let count = bytes.chunks(PAYLOAD).len();
    bytes
        .chunks(PAYLOAD)
        .enumerate()
        .map(|(index, part)| {
            let mut packet = vec![0; REPORT_SIZE];
            packet[0] = 5;
            packet[1..5].copy_from_slice(&token.to_le_bytes());
            packet[5] = u8::from(index + 1 == count);
            packet[6..HEADER_SIZE].copy_from_slice(&(index as u32).to_le_bytes());
            packet[HEADER_SIZE..HEADER_SIZE + part.len()].copy_from_slice(part);
            packet
        })
        .collect()
}

pub struct Decoder {
    id: i32,
    token: u32,
    next: u32,
    buffer: Vec<u8>,
}

impl Decoder {
    pub fn new(id: i32) -> Self {
        Self {
            id,
            token: 0,
            next: 0,
            buffer: Vec::new(),
        }
    }

    /// The data of the reply to this request, once its last report arrives.
    pub fn feed(&mut self, report: &[u8]) -> Vec<Value> {
        if report.len() != REPORT_SIZE || report[0] != 5 || report[5] > 1 {
            return Vec::new();
        }
        let word = |at: usize| {
            u32::from_le_bytes([report[at], report[at + 1], report[at + 2], report[at + 3]])
        };
        let (incoming, sequence) = (word(1), word(6));
        if sequence == 0 {
            self.token = incoming;
            self.buffer.clear();
            self.next = 0;
        }
        if self.token != incoming || self.next != sequence || sequence >= MAX_FRAGMENTS as u32 {
            return Vec::new();
        }
        self.next += 1;
        self.buffer.extend_from_slice(&report[HEADER_SIZE..]);
        if report[5] == 0 {
            return Vec::new();
        }
        self.next = 0;
        let end = self
            .buffer
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(self.buffer.len());
        let result = json::parse(&self.buffer[..end]).unwrap_or_default();
        self.buffer.clear();
        // Notifications can share the same endpoint. The camera chooses its own
        // fragment token on replies, but echoes the request ID in the JSON.
        if result["id"].int(-1) != self.id || result["type"].int(-1) != REPLY {
            return Vec::new();
        }
        result["data"].items().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn packet_round_trip() {
        let data = vec![json!({"cmd": 582, "text": "\u{1234}".repeat(2050)})];
        let packets = encode(REPLY, 7, &data, 0x1234_5678);
        assert!(packets.len() > 2);
        assert_eq!(packets[0].len(), 1024);
        assert_eq!(hex(&packets[0][..10]), "05785634120000000000");
        assert_eq!(hex(&packets[1][..10]), "05785634120001000000");
        assert_eq!(packets[packets.len() - 1][5], 1);
        let (mut good, mut stale, mut lost) = (Decoder::new(7), Decoder::new(6), Decoder::new(7));
        for (index, packet) in packets.iter().enumerate() {
            let expected = if index + 1 == packets.len() {
                data.clone()
            } else {
                Vec::new()
            };
            assert_eq!(good.feed(packet), expected);
            assert!(stale.feed(packet).is_empty());
            if index != 1 {
                assert!(lost.feed(packet).is_empty());
            }
        }
        let mut small = encode(REPLY, 7, &[json!(1)], 99).remove(0);
        assert!(good.feed(&small[..small.len() - 2]).is_empty());
        small[0] = 4;
        assert!(good.feed(&small).is_empty());
        assert!(good.feed(&encode(GET, 7, &[json!(1)], 99)[0]).is_empty());
    }
}
