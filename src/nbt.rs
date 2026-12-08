//! Small NBT helpers: field reads by name and SNBT text for item compounds.

use mod_api::*;
use std::fmt::Write;

/// The value of `key` in `c`.
pub fn get<'a>(c: &'a Compound, key: &str) -> Option<&'a Tag> {
    c.iter().find(|(k, _)| k.0.iter().copied().eq(key.encode_utf16())).map(|(_, v)| v)
}

pub fn int(c: &Compound, key: &str) -> Option<i64> {
    get(c, key).and_then(as_int)
}

pub fn as_int(t: &Tag) -> Option<i64> {
    match t {
        Tag::Byte(v) => Some(*v as i64),
        Tag::Short(v) => Some(*v as i64),
        Tag::Int(v) => Some(*v as i64),
        Tag::Long(v) => Some(*v),
        Tag::Float(b) => Some(f32::from_bits(*b) as i64),
        Tag::Double(b) => Some(f64::from_bits(*b) as i64),
        _ => None,
    }
}

pub fn string(c: &Compound, key: &str) -> Option<String> {
    match get(c, key)? {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

pub fn compound<'a>(c: &'a Compound, key: &str) -> Option<&'a Compound> {
    match get(c, key)? {
        Tag::Compound(v) => Some(v),
        _ => None,
    }
}

pub fn list<'a>(c: &'a Compound, key: &str) -> Option<&'a [Tag]> {
    match get(c, key)? {
        Tag::List(v) => Some(v),
        _ => None,
    }
}

/// `t` as SNBT (`{id:"minecraft:stone",count:3}`), the form `item_from_snbt` reads.
pub fn snbt(t: &Tag, out: &mut String) {
    match t {
        Tag::End => {}
        Tag::Byte(v) => {
            let _ = write!(out, "{v}b");
        }
        Tag::Short(v) => {
            let _ = write!(out, "{v}s");
        }
        Tag::Int(v) => {
            let _ = write!(out, "{v}");
        }
        Tag::Long(v) => {
            let _ = write!(out, "{v}L");
        }
        Tag::Float(b) => {
            let _ = write!(out, "{:?}f", f32::from_bits(*b));
        }
        Tag::Double(b) => {
            let _ = write!(out, "{:?}d", f64::from_bits(*b));
        }
        Tag::ByteArray(v) => {
            out.push_str("[B;");
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{}b", *x as i8);
            }
            out.push(']');
        }
        Tag::String(s) => quote(&s.to_string_lossy(), out),
        Tag::List(v) => {
            out.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                snbt(x, out);
            }
            out.push(']');
        }
        Tag::Compound(c) => compound_snbt(c, out),
        Tag::IntArray(v) => {
            out.push_str("[I;");
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{x}");
            }
            out.push(']');
        }
        Tag::LongArray(v) => {
            out.push_str("[L;");
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{x}L");
            }
            out.push(']');
        }
    }
}

/// A compound as SNBT.
pub fn compound_snbt(c: &Compound, out: &mut String) {
    compound_snbt_without(c, &[], out)
}

/// A compound as SNBT, leaving out the keys `skip` (an item's `Slot` and `count`).
pub fn compound_snbt_without(c: &Compound, skip: &[&str], out: &mut String) {
    out.push('{');
    let mut first = true;
    for (k, v) in c {
        let key = k.to_string_lossy();
        if skip.contains(&key.as_str()) {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        quote(&key, out);
        out.push(':');
        snbt(v, out);
    }
    out.push('}');
}

fn quote(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out.push('"');
}
