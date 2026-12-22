//! The packets that travel between players and the jam server, over UDP.
//!
//! Every packet starts with the two bytes "OJ" and a kind byte, so stray
//! traffic is ignored.

pub const MAGIC: [u8; 2] = *b"OJ";
pub const VERSION: u8 = 1;
/// Longest name or session code we accept.
pub const MAX_TEXT: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub id: u8,
    pub name: String,
    /// Round trip between that player and the server, in milliseconds.
    pub rtt_ms: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Packet {
    /// player → server: ask to join
    Hello { version: u8, code: String, name: String },
    /// server → player: you're in, with this id
    Welcome { id: u8 },
    /// server → player: not let in
    Refused { reason: String },
    /// either way: one Opus frame. From the server it's the mix of everyone else.
    Audio { seq: u32, data: Vec<u8> },
    /// either way: measures the round trip
    Ping { t_us: u64 },
    Pong { t_us: u64 },
    /// server → player: who is in the session (sent about once a second)
    Roster { players: Vec<Player> },
    /// player → server: leaving
    Bye,
    /// player → server: also send me each other player on their own
    /// (Ouroboros Studio uses each partner as a separate input)
    Separate { on: bool },
    /// server → player (after `Separate`): one Opus frame of one player
    PlayerAudio { from: u8, seq: u32, data: Vec<u8> },
}

fn put_text(out: &mut Vec<u8>, s: &str) {
    let b: Vec<u8> = s.bytes().take(MAX_TEXT).collect();
    out.push(b.len() as u8);
    out.extend_from_slice(&b);
}

fn take_text(b: &[u8], at: &mut usize) -> Option<String> {
    let n = *b.get(*at)? as usize;
    let s = b.get(*at + 1..*at + 1 + n)?;
    *at += 1 + n;
    Some(String::from_utf8_lossy(s).into_owned())
}

impl Packet {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&MAGIC);
        match self {
            Packet::Hello { version, code, name } => {
                out.push(1);
                out.push(*version);
                put_text(out, code);
                put_text(out, name);
            }
            Packet::Welcome { id } => {
                out.push(2);
                out.push(*id);
            }
            Packet::Refused { reason } => {
                out.push(3);
                put_text(out, reason);
            }
            Packet::Audio { seq, data } => {
                out.push(4);
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(data);
            }
            Packet::Ping { t_us } => {
                out.push(5);
                out.extend_from_slice(&t_us.to_le_bytes());
            }
            Packet::Pong { t_us } => {
                out.push(6);
                out.extend_from_slice(&t_us.to_le_bytes());
            }
            Packet::Roster { players } => {
                out.push(7);
                out.push(players.len() as u8);
                for p in players {
                    out.push(p.id);
                    out.extend_from_slice(&p.rtt_ms.to_le_bytes());
                    put_text(out, &p.name);
                }
            }
            Packet::Bye => out.push(8),
            Packet::Separate { on } => {
                out.push(9);
                out.push(*on as u8);
            }
            Packet::PlayerAudio { from, seq, data } => {
                out.push(10);
                out.push(*from);
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(data);
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<Packet> {
        if b.len() < 3 || b[..2] != MAGIC {
            return None;
        }
        let body = &b[3..];
        let u64_at = |i: usize| -> Option<u64> { Some(u64::from_le_bytes(body.get(i..i + 8)?.try_into().ok()?)) };
        Some(match b[2] {
            1 => {
                let version = *body.first()?;
                let mut at = 1;
                let code = take_text(body, &mut at)?;
                let name = take_text(body, &mut at)?;
                Packet::Hello { version, code, name }
            }
            2 => Packet::Welcome { id: *body.first()? },
            3 => Packet::Refused { reason: take_text(body, &mut 0)? },
            4 => {
                let seq = u32::from_le_bytes(body.get(0..4)?.try_into().ok()?);
                Packet::Audio { seq, data: body[4..].to_vec() }
            }
            5 => Packet::Ping { t_us: u64_at(0)? },
            6 => Packet::Pong { t_us: u64_at(0)? },
            7 => {
                let n = *body.first()? as usize;
                let mut at = 1;
                let mut players = Vec::with_capacity(n);
                for _ in 0..n {
                    let id = *body.get(at)?;
                    let rtt_ms = u16::from_le_bytes(body.get(at + 1..at + 3)?.try_into().ok()?);
                    at += 3;
                    let name = take_text(body, &mut at)?;
                    players.push(Player { id, name, rtt_ms });
                }
                Packet::Roster { players }
            }
            8 => Packet::Bye,
            9 => Packet::Separate { on: *body.first()? != 0 },
            10 => {
                let from = *body.first()?;
                let seq = u32::from_le_bytes(body.get(1..5)?.try_into().ok()?);
                Packet::PlayerAudio { from, seq, data: body[5..].to_vec() }
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let all = [
            Packet::Hello { version: VERSION, code: "chicken".into(), name: "Wildo".into() },
            Packet::Welcome { id: 3 },
            Packet::Refused { reason: "Wrong session code".into() },
            Packet::Audio { seq: 77, data: vec![1, 2, 3, 250] },
            Packet::Ping { t_us: 123_456_789 },
            Packet::Pong { t_us: 9 },
            Packet::Roster {
                players: vec![
                    Player { id: 1, name: "Wildo".into(), rtt_ms: 12 },
                    Player { id: 2, name: "Sam".into(), rtt_ms: 48 },
                ],
            },
            Packet::Bye,
        ];
        let mut buf = Vec::new();
        for p in all {
            p.encode(&mut buf);
            assert_eq!(Packet::decode(&buf), Some(p));
        }
    }

    #[test]
    fn junk_is_ignored() {
        assert_eq!(Packet::decode(b"hello"), None);
        assert_eq!(Packet::decode(b"OJ"), None);
        assert_eq!(Packet::decode(b"OJ\x01"), None);
        assert_eq!(Packet::decode(b"OJ\x07\x05"), None);
    }

    #[test]
    fn long_names_are_cut() {
        let mut buf = Vec::new();
        Packet::Hello { version: 1, code: String::new(), name: "x".repeat(200) }.encode(&mut buf);
        match Packet::decode(&buf) {
            Some(Packet::Hello { name, .. }) => assert_eq!(name.len(), MAX_TEXT),
            other => panic!("{other:?}"),
        }
    }
}
