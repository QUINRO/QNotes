//! Page blob codec.
//!
//! A page's items are stored as one deflate-compressed blob:
//!
//! ```text
//! blob    = version:u8 (=1)  deflate( count:varint  item* )
//! item    = 0  len:varint  json[len]                         -- any item, as JSON
//!         | 1  head_len:varint  head_json  n:varint  point*  -- stroke, ink packed
//! point   = zigzag(dx):varint  zigzag(dy):varint  pressure:u16le
//! ```
//!
//! `head_json` is the stroke without `pts`. Coordinates are quantised to 1/64 px and stored as deltas, so a
//! typical sample costs 3 to 5 bytes before compression instead of about 25 bytes of JSON. Strokes whose
//! coordinates or pressure fall outside the packable range stay JSON, so nothing is ever lost or clamped.

use crate::error::{Result, corrupt};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use qn_core::model::{InkPoint, Item, Stroke};
use serde_json::Value;
use std::io::{Read, Write};

const VERSION: u8 = 1;
const JSON_ITEM: u8 = 0;
const PACKED_STROKE: u8 = 1;
const SCALE: f32 = 64.;
const MAX_ITEMS: u64 = 5_000_000;
const MAX_POINTS: u64 = 4_000_000;
const MAX_COORD: f32 = 1.0e7;

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8> {
        let b = *self.data.get(self.pos).ok_or_else(|| crate::error::Error::Corrupt("blob ends early".into()))?;
        self.pos += 1;
        Ok(b)
    }

    fn varint(&mut self) -> Result<u64> {
        let mut result = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            result |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(result);
            }
        }
        corrupt("varint is too long")
    }

    fn bytes(&mut self, len: u64) -> Result<&'a [u8]> {
        let end = usize::try_from(len)
            .ok()
            .and_then(|len| self.pos.checked_add(len))
            .filter(|&end| end <= self.data.len());
        let Some(end) = end else { return corrupt("blob length exceeds data") };
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
}

fn packable(stroke: &Stroke) -> bool {
    stroke.pts.iter().all(|p| {
        p.x.is_finite()
            && p.y.is_finite()
            && p.x.abs() <= MAX_COORD
            && p.y.abs() <= MAX_COORD
            && (0. ..=1.).contains(&p.p)
    })
}

fn quantise(v: f32) -> i64 {
    (v * SCALE).round() as i64
}

pub fn encode(items: &[Item]) -> Result<Vec<u8>> {
    let mut payload = Vec::with_capacity(items.len() * 64);
    put_varint(&mut payload, items.len() as u64);
    for item in items {
        match item {
            Item::Stroke(stroke) if packable(stroke) => {
                let mut head = item.to_map();
                head.remove("pts");
                let head = serde_json::to_vec(&Value::Object(head))?;
                payload.push(PACKED_STROKE);
                put_varint(&mut payload, head.len() as u64);
                payload.extend_from_slice(&head);
                put_varint(&mut payload, stroke.pts.len() as u64);
                let (mut qx, mut qy) = (0i64, 0i64);
                for p in &stroke.pts {
                    let (x, y) = (quantise(p.x), quantise(p.y));
                    put_varint(&mut payload, zigzag(x - qx));
                    put_varint(&mut payload, zigzag(y - qy));
                    payload.extend_from_slice(&((p.p * 65535.).round() as u16).to_le_bytes());
                    (qx, qy) = (x, y);
                }
            }
            other => {
                let json = serde_json::to_vec(&other.to_value())?;
                payload.push(JSON_ITEM);
                put_varint(&mut payload, json.len() as u64);
                payload.extend_from_slice(&json);
            }
        }
    }
    let mut out = vec![VERSION];
    let mut encoder = DeflateEncoder::new(out, Compression::fast());
    encoder.write_all(&payload)?;
    out = encoder.finish()?;
    Ok(out)
}

pub fn decode(blob: &[u8]) -> Result<Vec<Item>> {
    let Some((&version, rest)) = blob.split_first() else { return corrupt("empty page blob") };
    if version != VERSION {
        return corrupt(format!("unsupported page blob version {version}"));
    }
    let mut payload = Vec::new();
    DeflateDecoder::new(rest).read_to_end(&mut payload).map_err(|e| crate::error::Error::Corrupt(format!("deflate: {e}")))?;
    let mut r = Reader { data: &payload, pos: 0 };
    let count = r.varint()?;
    if count > MAX_ITEMS {
        return corrupt("page claims too many items");
    }
    let mut items = Vec::with_capacity(count.min(100_000) as usize);
    for _ in 0..count {
        match r.byte()? {
            JSON_ITEM => {
                let len = r.varint()?;
                let value: Value = serde_json::from_slice(r.bytes(len)?)?;
                items.push(Item::from_value(value)?);
            }
            PACKED_STROKE => {
                let len = r.varint()?;
                let mut head: Value = serde_json::from_slice(r.bytes(len)?)?;
                let n = r.varint()?;
                if n > MAX_POINTS {
                    return corrupt("stroke claims too many points");
                }
                let mut pts = Vec::with_capacity(n as usize);
                let (mut qx, mut qy) = (0i64, 0i64);
                for _ in 0..n {
                    qx += unzigzag(r.varint()?);
                    qy += unzigzag(r.varint()?);
                    let raw = r.bytes(2)?;
                    let p = f32::from(u16::from_le_bytes([raw[0], raw[1]])) / 65535.;
                    pts.push(InkPoint { x: qx as f32 / SCALE, y: qy as f32 / SCALE, p });
                }
                let Item::Stroke(mut stroke) = Item::from_value({
                    head["pts"] = Value::Array(vec![]);
                    head
                })?
                else {
                    return corrupt("packed stroke head is not a stroke");
                };
                stroke.pts = pts;
                items.push(Item::Stroke(stroke));
            }
            tag => return corrupt(format!("unknown item tag {tag}")),
        }
    }
    if r.pos != payload.len() {
        return corrupt("trailing bytes after the last item");
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stroke(id: &str, pts: &[[f64; 3]]) -> Item {
        Item::from_value(json!({"id":id,"type":"stroke","tool":"pen","color":"#112233","size":2.5,"opacity":0.8,"pts":pts,"style":"x"}))
            .unwrap()
    }

    #[test]
    fn varints_and_zigzag_round_trip_extremes() {
        for v in [0i64, 1, -1, 63, -64, 64, i32::MAX as i64, i32::MIN as i64, i64::MAX / 2, i64::MIN / 2] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
        for v in [0u64, 127, 128, 300, u32::MAX as u64, u64::MAX] {
            let mut out = vec![];
            put_varint(&mut out, v);
            assert_eq!(Reader { data: &out, pos: 0 }.varint().unwrap(), v);
        }
    }

    #[test]
    fn strokes_round_trip_within_a_64th_of_a_pixel() {
        let pts = [[100., 69.2, 0.4], [112.37, 71.8, 0.43], [-5.5, -300.123, 1.0], [0., 0., 0.]];
        let blob = encode(&[stroke("a", &pts)]).unwrap();
        let back = decode(&blob).unwrap();
        let Item::Stroke(s) = &back[0] else { panic!("stroke expected") };
        assert_eq!((s.id.as_str(), s.tool.as_str(), s.color.as_str(), s.size, s.opacity), ("a", "pen", "#112233", 2.5, Some(0.8)));
        assert_eq!(s.extra["style"], "x");
        for (got, want) in s.pts.iter().zip(&pts) {
            assert!((f64::from(got.x) - want[0]).abs() <= 1. / 128. + 1e-6, "{} vs {}", got.x, want[0]);
            assert!((f64::from(got.y) - want[1]).abs() <= 1. / 128. + 1e-6);
            assert!((f64::from(got.p) - want[2]).abs() <= 1e-4);
        }
    }

    #[test]
    fn quantised_values_are_stable_across_repeated_saves() {
        let blob = encode(&[stroke("a", &[[69.2, 71.8, 0.43], [90.01, 12.99, 0.5]])]).unwrap();
        let once = decode(&blob).unwrap();
        let twice = decode(&encode(&once).unwrap()).unwrap();
        assert_eq!(once, twice, "re-saving must not drift");
    }

    #[test]
    fn unpackable_strokes_and_other_items_stay_exact_json() {
        let wild = stroke("wild", &[[1., 2., 7.5], [3., 4., -2.]]); // pressure outside 0..1
        let text = Item::from_value(json!({"id":"t","type":"text","text":"مرحبا 👩‍💻","x":3,"runs":[{"start":0,"end":2}]})).unwrap();
        let table = Item::from_value(json!({"id":"b","type":"table","rows":1,"cells":[["a"]]})).unwrap();
        let items = vec![wild, text, table];
        assert_eq!(decode(&encode(&items).unwrap()).unwrap(), items);
    }

    #[test]
    fn dense_ink_is_much_smaller_than_json() {
        let pts: Vec<[f64; 3]> = (0..2000).map(|i| [100. + i as f64 * 0.37, 200. + (i as f64 * 0.05).sin() * 40., 0.5]).collect();
        let item = stroke("dense", &pts);
        let json_len = serde_json::to_vec(&item.to_value()).unwrap().len();
        let blob = encode(&[item]).unwrap().len();
        println!("2000 points: json {json_len} bytes, blob {blob} bytes");
        assert!(blob * 4 < json_len, "blob {blob} vs json {json_len}");
    }

    #[test]
    fn corrupt_blobs_are_errors_not_panics() {
        let good = encode(&[stroke("a", &[[1., 2., 0.5], [3., 4., 0.5]])]).unwrap();
        assert!(decode(&[]).is_err());
        assert!(decode(&[9, 1, 2, 3]).is_err());
        assert!(decode(&good[..good.len() / 2]).is_err());
        for i in 1..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0xff;
            let _ = decode(&bad); // must not panic or allocate wildly
        }
    }

    #[test]
    fn an_empty_page_round_trips() {
        assert_eq!(decode(&encode(&[]).unwrap()).unwrap(), vec![]);
    }
}
