//! How a match goes to the central server: every event, whole, in order. The
//! same file is in the server and in the central server: change both together.
//!
//! A batch is `APB1`, the run (16 bytes, a new one each time a server starts),
//! its number in the run (u64), and the events, compressed. An event is
//! `[match][kind][what follows][flags][player][time][value f32][type u64][data]`:
//! numbers as varints, the time as the step from the event before it in the
//! batch. Value, type and data are left out when they are zero or empty.

#![allow(dead_code)] // each side uses its half

pub const MAGIC: &[u8; 4] = b"APB1";
/// The most a batch may hold, unpacked.
pub const MOST: usize = 64 << 20;

/// Kinds besides the ones a match itself is told of (`1` to `9`).
pub mod kind {
    /// A match begins (`ty`: its level, `data`: JSON, its lobby and server).
    pub const OPEN: u32 = 100;
    pub const CLOSE: u32 = 101;
    /// The clock the server shows now (`value`), for the log.
    pub const SHOWN: u32 = 102;
    /// The account behind the slot told of next (`ty`), as the log has it.
    pub const ACCOUNT: u32 = 103;
    /// The server stops: all its matches are over.
    pub const END: u32 = 104;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event<'a> {
    pub game: u32,
    pub kind: u32,
    pub flags: u32,
    pub player: u32,
    pub value: f32,
    pub at_us: u64,
    pub ty: u64,
    pub data: &'a [u8],
}

const VALUE: u8 = 1;
const TYPE: u8 = 2;
const DATA: u8 = 4;

fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn take(d: &mut &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for i in 0..10 {
        let (b, rest) = d.split_first()?;
        *d = rest;
        v |= u64::from(b & 0x7f).checked_shl(7 * i)?;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn cut<'a>(d: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, rest) = d.split_at_checked(n)?;
    *d = rest;
    Some(a)
}

/// Events one after another.
#[derive(Default)]
pub struct Writer {
    pub out: Vec<u8>,
    last: u64,
}

impl Writer {
    pub fn add(&mut self, e: &Event) {
        let o = &mut self.out;
        put(o, e.game.into());
        put(o, e.kind.into());
        let has = u8::from(e.value.to_bits() != 0) * VALUE | u8::from(e.ty != 0) * TYPE | u8::from(!e.data.is_empty()) * DATA;
        o.push(has);
        put(o, e.flags.into());
        put(o, e.player.into());
        let step = e.at_us.wrapping_sub(self.last) as i64;
        put(o, ((step << 1) ^ (step >> 63)) as u64);
        self.last = e.at_us;
        if has & VALUE != 0 {
            o.extend(e.value.to_bits().to_le_bytes());
        }
        if has & TYPE != 0 {
            o.extend(e.ty.to_le_bytes());
        }
        if has & DATA != 0 {
            put(o, e.data.len() as u64);
            o.extend(e.data);
        }
    }
}

/// The events of `Writer`. Ends at the first that isn't whole; `whole` then
/// says no.
pub struct Reader<'a> {
    d: &'a [u8],
    last: u64,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Self { d, last: 0 }
    }

    pub fn whole(&self) -> bool {
        self.d.is_empty()
    }

    fn one(&mut self) -> Option<Event<'a>> {
        let mut d = self.d;
        let small = |d: &mut &'a [u8]| take(d).and_then(|v| u32::try_from(v).ok());
        let (game, kind) = (small(&mut d)?, small(&mut d)?);
        let has = cut(&mut d, 1)?[0];
        let (flags, player) = (small(&mut d)?, small(&mut d)?);
        let z = take(&mut d)?;
        let at_us = self.last.wrapping_add(((z >> 1) as i64 ^ -((z & 1) as i64)) as u64);
        let value = if has & VALUE != 0 { f32::from_bits(u32::from_le_bytes(cut(&mut d, 4)?.try_into().ok()?)) } else { 0.0 };
        let ty = if has & TYPE != 0 { u64::from_le_bytes(cut(&mut d, 8)?.try_into().ok()?) } else { 0 };
        let data = if has & DATA != 0 {
            let n = usize::try_from(take(&mut d)?).ok()?;
            cut(&mut d, n)?
        } else {
            &[]
        };
        (self.d, self.last) = (d, at_us);
        Some(Event { game, kind, flags, player, value, at_us, ty, data })
    }
}

impl<'a> Iterator for Reader<'a> {
    type Item = Event<'a>;
    fn next(&mut self) -> Option<Event<'a>> {
        if self.d.is_empty() { None } else { self.one() }
    }
}

/// A batch, ready to send.
pub fn batch(run: &[u8; 16], number: u64, events: &[u8]) -> Vec<u8> {
    let mut out = [&MAGIC[..], run, &number.to_le_bytes()].concat();
    out.extend(zstd::bulk::compress(events, 3).unwrap_or_default());
    out
}

/// Its run, its number and its events.
pub fn open(d: &[u8]) -> Option<([u8; 16], u64, Vec<u8>)> {
    let d = d.strip_prefix(MAGIC)?;
    let (run, d) = d.split_first_chunk::<16>()?;
    let (n, d) = d.split_first_chunk::<8>()?;
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(zstd::Decoder::new(d).ok()?, MOST as u64 + 1), &mut out).ok()?;
    (out.len() <= MOST).then_some((*run, u64::from_le_bytes(*n), out))
}

/// Signs what is sent to the central server: the key's secret half never goes
/// along.
pub fn sign(secret: &str, what: &str, id: &str, unix: u64, name: &str, body: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha256};
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).expect("hmac takes any key");
    mac.update(format!("apollo-1\n{what}\n{id}\n{unix}\n{name}\n{}", hex(&Sha256::digest(body))).as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// A replay's file name, and nothing that leads anywhere else.
pub fn replay_name(s: &str) -> bool {
    s.len() < 200 && s.strip_suffix(".butter").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_arrives_as_it_was() {
        let mut x = 7u64;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let bytes: Vec<u8> = (0..4096).map(|_| rnd() as u8).collect();
        let odd = [0u32, 0x8000_0000, f32::NAN.to_bits(), 0x7fc0_1234, f32::INFINITY.to_bits(), 1, 19.5f32.to_bits()];
        let events: Vec<Event> = (0..100_000)
            .map(|_| {
                let at = rnd() as usize % 4000;
                Event {
                    game: rnd() as u32 >> (rnd() % 32), kind: rnd() as u32 % 105, flags: rnd() as u32 % 8, player: rnd() as u32 >> (rnd() % 32),
                    value: f32::from_bits(odd[rnd() as usize % odd.len()]), at_us: rnd() >> (rnd() % 64), ty: rnd() * (rnd() % 2), data: &bytes[at..at + rnd() as usize % 90],
                }
            })
            .collect();
        let mut w = Writer::default();
        events.iter().for_each(|e| w.add(e));
        let b = batch(&[9; 16], u64::MAX - 1, &w.out);
        let (run, n, d) = open(&b).unwrap();
        assert_eq!((run, n), ([9; 16], u64::MAX - 1));
        let mut r = Reader::new(&d);
        let mut same = 0;
        for (a, b) in r.by_ref().zip(&events) {
            assert_eq!(a.value.to_bits(), b.value.to_bits());
            assert_eq!(Event { value: 0.0, ..a }, Event { value: 0.0, ..b.clone() });
            same += 1;
        }
        assert!(same == events.len() && r.whole());
    }

    #[test]
    fn what_is_broken_is_never_more_than_an_end() {
        let mut w = Writer::default();
        for i in 0..50 {
            w.add(&Event { game: 1, kind: 2, flags: 1, player: 3, value: 1.5, at_us: 1_000_000 * i, ty: 77, data: &[1, 2, 3] });
        }
        for n in 0..w.out.len() {
            let mut r = Reader::new(&w.out[..n]);
            assert!(r.by_ref().count() < 50);
        }
        // A length nobody has.
        let mut r = Reader::new(&[1, 2, DATA, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1, 5]);
        assert!(r.next().is_none() && !r.whole());
        assert!(open(b"APB1").is_none() && open(b"").is_none());
    }

    #[test]
    fn only_a_replay_is_a_replay() {
        assert!(replay_name("2026-12-29_05-32-07_0756c5e8-a1f8-465c-817f-dd5a4672f3a0.butter"));
        for bad in ["", ".butter", "../x.butter", "a/b.butter", "a\\b.butter", "x.json", "C:x.butter", "a..butter.exe"] {
            assert!(!replay_name(bad), "{bad}");
        }
    }
}
