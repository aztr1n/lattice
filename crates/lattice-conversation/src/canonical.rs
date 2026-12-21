// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

//! 规范 JSON 序列化——工具参数摘要、会话库配置摘要与 provider 投影共用的确定性实现。
//!
//! Object keys are sorted explicitly at every depth: `serde_json::Map`
//! iteration order is a build-time choice (the `preserve_order` feature),
//! never a canonicalization guarantee. Array order is data and is preserved.
//! No whitespace is emitted; scalars use serde_json's own formatting so
//! number rendering matches the rest of the wire surface.
//!
//! The workspace builds serde_json without `preserve_order`, so `Map` is a
//! `BTreeMap` and no `Value` can present unsorted entries: the sort is
//! forward defense against a future feature unification and is **not
//! observable through `canonical_json` today**. That is why [`write_object`]
//! takes an entry sequence rather than a `Map` — it is the one seam where
//! the sort can be driven, and `object_entries_are_sorted_by_the_writer`
//! is what keeps it alive.

use std::fmt::{self, Write as _};
use std::ops::Range;

use serde::Serialize;
use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant, Serializer,
};
use serde_json::{Value, ser::CompactFormatter};
use thiserror::Error;

/// Maximum JSON container nesting depth matching `serde_json`'s default recursion limit.
pub const MAX_CANONICAL_JSON_DEPTH: usize = 128;

/// Error returned by streaming canonical JSON serialization.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CanonicalJsonError {
    /// Container nesting exceeded [`MAX_CANONICAL_JSON_DEPTH`].
    #[error("canonical JSON nesting depth exceeded limit ({MAX_CANONICAL_JSON_DEPTH})")]
    RecursionLimitExceeded,
    /// A map key did not serialize to a JSON string-compatible scalar.
    #[error("canonical JSON map key must be a string")]
    KeyMustBeString,
    /// Underlying serializer or `Serialize` implementation error.
    #[error("{0}")]
    Message(String),
}

impl ser::Error for CanonicalJsonError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::Message(msg.to_string())
    }
}

/// Serialize `value` with byte-order–sorted object keys and no whitespace.
pub fn canonical_json(value: &Value) -> String {
    let mut out = Vec::new();
    write_value_bytes(value, &mut out);
    String::from_utf8(out).expect("canonical JSON is valid UTF-8")
}

/// Stream any `Serialize` value directly into `out` as canonical compact JSON
/// with byte-order–sorted object keys and [`MAX_CANONICAL_JSON_DEPTH`] nesting
/// protection.
pub fn write_canonical_json<T: Serialize + ?Sized>(
    value: &T,
    out: &mut Vec<u8>,
) -> Result<(), CanonicalJsonError> {
    let mut serializer = CanonicalSerializer { out, depth: 0 };
    value.serialize(&mut serializer)
}

/// Serialize any `Serialize` value directly into a canonical compact JSON byte
/// buffer without constructing an intermediate `serde_json::Value` tree.
pub fn to_canonical_json_vec<T: Serialize + ?Sized>(
    value: &T,
) -> Result<Vec<u8>, CanonicalJsonError> {
    let mut out = Vec::new();
    write_canonical_json(value, &mut out)?;
    Ok(out)
}

fn write_value_bytes(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                out.extend_from_slice(b"{}");
            } else {
                write_object_bytes(
                    map.iter()
                        .map(|(key, value)| (key.as_str(), value))
                        .collect(),
                    out,
                );
            }
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_value_bytes(item, out);
            }
            out.push(b']');
        }
        // Null/bool/number/string: stream directly through serde_json's CompactFormatter.
        scalar => {
            let mut ser = serde_json::Serializer::with_formatter(&mut *out, CompactFormatter);
            scalar
                .serialize(&mut ser)
                .expect("writing a JSON scalar to Vec<u8> is infallible");
        }
    }
}

/// Write one object from its entries, sorted by key. Takes a sequence rather
/// than a `Map` so the sort is exercisable without a `preserve_order` build.
fn write_object_bytes(mut entries: Vec<(&str, &Value)>, out: &mut Vec<u8>) {
    entries.sort_unstable_by_key(|(key, _)| *key);
    out.push(b'{');
    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_json_str(key, out);
        out.push(b':');
        write_value_bytes(value, out);
    }
    out.push(b'}');
}

#[cfg(test)]
fn write_object(entries: Vec<(&str, &Value)>, out: &mut String) {
    let mut buf = Vec::new();
    write_object_bytes(entries, &mut buf);
    out.push_str(std::str::from_utf8(&buf).expect("canonical JSON is valid UTF-8"));
}

fn write_json_str(value: &str, out: &mut Vec<u8>) {
    // Escaping stays with serde_json; a hand-rolled escaper would drift from
    // the format used for every other string on this surface.
    let mut ser = serde_json::Serializer::with_formatter(out, CompactFormatter);
    value
        .serialize(&mut ser)
        .expect("writing a JSON string to Vec<u8> is infallible");
}

struct CanonicalSerializer<'a> {
    out: &'a mut Vec<u8>,
    depth: usize,
}

impl CanonicalSerializer<'_> {
    fn enter_containers(&mut self, count: usize) -> Result<(), CanonicalJsonError> {
        if self.depth + count >= MAX_CANONICAL_JSON_DEPTH {
            return Err(CanonicalJsonError::RecursionLimitExceeded);
        }
        self.depth += count;
        Ok(())
    }

    fn write_scalar<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonicalJsonError> {
        let mut ser = serde_json::Serializer::with_formatter(&mut *self.out, CompactFormatter);
        value
            .serialize(&mut ser)
            .map_err(|err| CanonicalJsonError::Message(err.to_string()))
    }
}

impl<'a> Serializer for &'a mut CanonicalSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    type SerializeSeq = CanonicalSeqSerializer<'a>;
    type SerializeTuple = CanonicalSeqSerializer<'a>;
    type SerializeTupleStruct = CanonicalSeqSerializer<'a>;
    type SerializeTupleVariant = CanonicalSeqSerializer<'a>;
    type SerializeMap = CanonicalMapSerializer<'a>;
    type SerializeStruct = CanonicalStructSerializer<'a>;
    type SerializeStructVariant = CanonicalStructSerializer<'a>;

    fn serialize_bool(self, v: bool) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_i8(self, v: i8) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_i16(self, v: i16) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_i32(self, v: i32) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_i64(self, v: i64) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_i128(self, v: i128) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_u8(self, v: u8) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_u16(self, v: u16) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_u32(self, v: u32) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_u64(self, v: u64) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_u128(self, v: u128) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_f32(self, v: f32) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_f64(self, v: f64) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_char(self, v: char) -> Result<(), Self::Error> {
        self.write_scalar(&v)
    }

    fn serialize_str(self, v: &str) -> Result<(), Self::Error> {
        write_json_str(v, self.out);
        Ok(())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), Self::Error> {
        self.enter_containers(1)?;
        let mut ser = serde_json::Serializer::with_formatter(&mut *self.out, CompactFormatter);
        let result = ser
            .serialize_bytes(v)
            .map_err(|err| CanonicalJsonError::Message(err.to_string()));
        self.depth -= 1;
        result
    }

    fn serialize_none(self) -> Result<(), Self::Error> {
        self.out.extend_from_slice(b"null");
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Self::Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Self::Error> {
        self.out.extend_from_slice(b"null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), Self::Error> {
        self.out.extend_from_slice(b"null");
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<(), Self::Error> {
        write_json_str(variant, self.out);
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.enter_containers(1)?;
        self.out.push(b'{');
        write_json_str(variant, self.out);
        self.out.push(b':');
        let result = value.serialize(&mut *self);
        self.depth -= 1;
        result?;
        self.out.push(b'}');
        Ok(())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.enter_containers(1)?;
        self.out.push(b'[');
        Ok(CanonicalSeqSerializer {
            out: self.out,
            depth: self.depth,
            first: true,
            close_outer: false,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.enter_containers(2)?;
        self.out.push(b'{');
        write_json_str(variant, self.out);
        self.out.push(b':');
        self.out.push(b'[');
        Ok(CanonicalSeqSerializer {
            out: self.out,
            depth: self.depth,
            first: true,
            close_outer: true,
        })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        self.enter_containers(1)?;
        Ok(CanonicalMapSerializer {
            out: self.out,
            depth: self.depth,
            keys: String::new(),
            vals: Vec::new(),
            entries: Vec::with_capacity(len.unwrap_or(0).min(64)),
            pending_key: None,
        })
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        self.enter_containers(1)?;
        Ok(CanonicalStructSerializer {
            out: self.out,
            depth: self.depth,
            entries: Vec::with_capacity(len.min(64)),
            buf: Vec::new(),
            close_outer: false,
        })
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.enter_containers(2)?;
        self.out.push(b'{');
        write_json_str(variant, self.out);
        self.out.push(b':');
        Ok(CanonicalStructSerializer {
            out: self.out,
            depth: self.depth,
            entries: Vec::with_capacity(len.min(64)),
            buf: Vec::new(),
            close_outer: true,
        })
    }
}

struct CanonicalSeqSerializer<'a> {
    out: &'a mut Vec<u8>,
    depth: usize,
    first: bool,
    close_outer: bool,
}

impl CanonicalSeqSerializer<'_> {
    fn push_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonicalJsonError> {
        if !self.first {
            self.out.push(b',');
        }
        self.first = false;
        let mut child = CanonicalSerializer {
            out: self.out,
            depth: self.depth,
        };
        value.serialize(&mut child)
    }

    fn finish(self) -> Result<(), CanonicalJsonError> {
        self.out.push(b']');
        if self.close_outer {
            self.out.push(b'}');
        }
        Ok(())
    }
}

impl SerializeSeq for CanonicalSeqSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.push_element(value)
    }

    fn end(self) -> Result<(), Self::Error> {
        self.finish()
    }
}

impl SerializeTuple for CanonicalSeqSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.push_element(value)
    }

    fn end(self) -> Result<(), Self::Error> {
        self.finish()
    }
}

impl SerializeTupleStruct for CanonicalSeqSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.push_element(value)
    }

    fn end(self) -> Result<(), Self::Error> {
        self.finish()
    }
}

impl SerializeTupleVariant for CanonicalSeqSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.push_element(value)
    }

    fn end(self) -> Result<(), Self::Error> {
        self.finish()
    }
}

struct CanonicalStructSerializer<'a> {
    out: &'a mut Vec<u8>,
    depth: usize,
    entries: Vec<(&'static str, Range<usize>)>,
    buf: Vec<u8>,
    close_outer: bool,
}

impl CanonicalStructSerializer<'_> {
    fn push_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), CanonicalJsonError> {
        let start = self.buf.len();
        let mut child = CanonicalSerializer {
            out: &mut self.buf,
            depth: self.depth,
        };
        value.serialize(&mut child)?;
        let end = self.buf.len();
        self.entries.push((key, start..end));
        Ok(())
    }

    fn finish(mut self) -> Result<(), CanonicalJsonError> {
        self.entries.sort_unstable_by_key(|(key, _)| *key);
        self.out.push(b'{');
        for (index, (key, range)) in self.entries.into_iter().enumerate() {
            if index > 0 {
                self.out.push(b',');
            }
            write_json_str(key, self.out);
            self.out.push(b':');
            self.out.extend_from_slice(&self.buf[range]);
        }
        self.out.push(b'}');
        if self.close_outer {
            self.out.push(b'}');
        }
        Ok(())
    }
}

impl SerializeStruct for CanonicalStructSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.push_field(key, value)
    }

    fn end(self) -> Result<(), Self::Error> {
        self.finish()
    }
}

impl SerializeStructVariant for CanonicalStructSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.push_field(key, value)
    }

    fn end(self) -> Result<(), Self::Error> {
        self.finish()
    }
}

struct CanonicalMapSerializer<'a> {
    out: &'a mut Vec<u8>,
    depth: usize,
    keys: String,
    vals: Vec<u8>,
    entries: Vec<(Range<usize>, Range<usize>)>,
    pending_key: Option<Range<usize>>,
}

impl SerializeMap for CanonicalMapSerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Self::Error> {
        let start = self.keys.len();
        key.serialize(MapKeySerializer {
            buf: &mut self.keys,
        })?;
        let end = self.keys.len();
        self.pending_key = Some(start..end);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        let key_range = self.pending_key.take().ok_or_else(|| {
            CanonicalJsonError::Message("serialize_value called before serialize_key".into())
        })?;
        let start = self.vals.len();
        let mut child = CanonicalSerializer {
            out: &mut self.vals,
            depth: self.depth,
        };
        value.serialize(&mut child)?;
        let end = self.vals.len();
        self.entries.push((key_range, start..end));
        Ok(())
    }

    fn end(mut self) -> Result<(), Self::Error> {
        self.entries
            .sort_by(|a, b| self.keys[a.0.clone()].cmp(&self.keys[b.0.clone()]));
        self.out.push(b'{');
        for (index, (key_range, val_range)) in self.entries.into_iter().enumerate() {
            if index > 0 {
                self.out.push(b',');
            }
            write_json_str(&self.keys[key_range], self.out);
            self.out.push(b':');
            self.out.extend_from_slice(&self.vals[val_range]);
        }
        self.out.push(b'}');
        Ok(())
    }
}

struct MapKeySerializer<'a> {
    buf: &'a mut String,
}

impl Serializer for MapKeySerializer<'_> {
    type Ok = ();
    type Error = CanonicalJsonError;

    type SerializeSeq = ser::Impossible<(), CanonicalJsonError>;
    type SerializeTuple = ser::Impossible<(), CanonicalJsonError>;
    type SerializeTupleStruct = ser::Impossible<(), CanonicalJsonError>;
    type SerializeTupleVariant = ser::Impossible<(), CanonicalJsonError>;
    type SerializeMap = ser::Impossible<(), CanonicalJsonError>;
    type SerializeStruct = ser::Impossible<(), CanonicalJsonError>;
    type SerializeStructVariant = ser::Impossible<(), CanonicalJsonError>;

    fn serialize_bool(self, v: bool) -> Result<(), Self::Error> {
        self.buf.push_str(if v { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_i16(self, v: i16) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_i32(self, v: i32) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_i64(self, v: i64) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_i128(self, v: i128) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_u8(self, v: u8) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_u16(self, v: u16) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_u32(self, v: u32) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_u64(self, v: u64) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_u128(self, v: u128) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{v}");
        Ok(())
    }

    fn serialize_f32(self, _v: f32) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_f64(self, _v: f64) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_char(self, v: char) -> Result<(), Self::Error> {
        self.buf.push(v);
        Ok(())
    }

    fn serialize_str(self, v: &str) -> Result<(), Self::Error> {
        self.buf.push_str(v);
        Ok(())
    }

    fn serialize_bytes(self, _v: &[u8]) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_none(self) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_unit(self) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<(), Self::Error> {
        self.buf.push_str(variant);
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<(), Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Err(CanonicalJsonError::KeyMustBeString)
    }

    fn collect_str<T: fmt::Display + ?Sized>(self, value: &T) -> Result<(), Self::Error> {
        let _ = write!(self.buf, "{value}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The only non-tautological guard on the sort. `serde_json::Map` is a
    /// `BTreeMap` in this workspace, so every `Value`-level order assertion
    /// below would pass with the sort deleted; this one drives the writer's
    /// entry sequence directly, which is what a `preserve_order` build would
    /// hand it.
    #[test]
    fn object_entries_are_sorted_by_the_writer() {
        let (one, two, three) = (json!(1), json!(2), json!({"z": 0, "a": 1}));
        let mut out = String::new();
        write_object(vec![("b", &one), ("", &three), ("a", &two)], &mut out);
        assert_eq!(out, r#"{"":{"a":1,"z":0},"a":2,"b":1}"#);
    }

    #[test]
    fn nested_objects_are_sorted_at_every_depth() {
        let a: Value =
            serde_json::from_str(r#"{"z":{"y":{"x":1,"a":2},"b":3},"a":[{"q":1,"p":2}]}"#).unwrap();
        let b: Value =
            serde_json::from_str(r#"{"a":[{"p":2,"q":1}],"z":{"b":3,"y":{"a":2,"x":1}}}"#).unwrap();
        let canonical = canonical_json(&a);
        assert_eq!(canonical, canonical_json(&b));
        assert_eq!(
            canonical,
            r#"{"a":[{"p":2,"q":1}],"z":{"b":3,"y":{"a":2,"x":1}}}"#
        );
        // Stable under re-canonicalization: parsing the output reproduces it.
        let reparsed: Value = serde_json::from_str(&canonical).unwrap();
        assert_eq!(canonical_json(&reparsed), canonical);
    }

    #[test]
    fn canonical_json_preserves_value_representation() {
        let golden_name = "golden_canonical_form";
        let golden: Value = serde_json::from_str(
            r#"{
                "s": "a\"b\né",
                "n": 1.5,
                "i": -3,
                "big": 9007199254740993,
                "t": true,
                "nil": null,
                "empty_obj": {},
                "empty_arr": [],
                "": "empty key"
            }"#,
        )
        .unwrap_or_else(|err| panic!("{golden_name}: {err}"));
        for (name, input, expected) in [
            (
                "array_order_is_preserved",
                json!({"items": [3, 1, 2, {"b": 1, "a": 2}, [9, 8]]}),
                Some(r#"{"items":[3,1,2,{"a":2,"b":1},[9,8]]}"#),
            ),
            // Pins whitespace, key order, escaping, and scalar rendering — the
            // signing/measure input must not drift.
            (
                golden_name,
                golden,
                Some(
                    r#"{"":"empty key","big":9007199254740993,"empty_arr":[],"empty_obj":{},"i":-3,"n":1.5,"nil":null,"s":"a\"b\né","t":true}"#,
                ),
            ),
            ("scalar_null", json!(null), None),
            ("scalar_true", json!(true), None),
            ("scalar_integer_zero", json!(0), None),
            ("scalar_negative_fraction", json!(-1.25), None),
            ("scalar_string", json!("x"), None),
            ("scalar_empty_array", json!([]), None),
            ("scalar_empty_object", json!({}), None),
        ] {
            let expected = expected.map(str::to_owned).unwrap_or_else(|| {
                serde_json::to_string(&input).unwrap_or_else(|err| panic!("{name}: {err}"))
            });
            assert_eq!(canonical_json(&input), expected, "{name}");
        }
    }

    #[test]
    fn streaming_canonical_matches_value_canonical_across_shapes() {
        use std::collections::BTreeMap;

        #[derive(Serialize)]
        struct Inner {
            z: i64,
            a: String,
            #[serde(rename = "")]
            empty_key: bool,
            #[serde(rename = "\n")]
            newline_key: u64,
            #[serde(rename = " ")]
            space_key: Option<f64>,
        }

        #[derive(Serialize)]
        #[serde(rename_all = "snake_case")]
        enum Tagged {
            Unit,
            Newtype(i32),
            Tuple(u8, &'static str),
            Struct { b: Vec<i32>, a: &'static str },
        }

        #[derive(Serialize)]
        struct Outer {
            z_nested: Inner,
            a_array: Vec<Value>,
            m_map: BTreeMap<String, Value>,
            e_variants: Vec<Tagged>,
            escaped: &'static str,
            numbers: (i64, u64, f64, f64),
            nil: Option<u32>,
        }

        let mut map = BTreeMap::new();
        map.insert("z".into(), json!({"b": 2, "a": 1}));
        map.insert("".into(), json!("empty"));
        map.insert("\n".into(), json!("newline-before-space"));
        map.insert(" ".into(), json!("space-after-newline"));
        map.insert("a\"b\\c".into(), json!([true, false, null, 0, -1.25]));

        let sample = Outer {
            z_nested: Inner {
                z: -42,
                a: "a\"b\n\t\\é🦀".into(),
                empty_key: true,
                newline_key: 9_007_199_254_740_993,
                space_key: Some(1.5),
            },
            a_array: vec![
                json!({"k2": 2, "k1": 1}),
                json!([3, 1, 2]),
                json!("plain"),
                json!(null),
            ],
            m_map: map,
            e_variants: vec![
                Tagged::Unit,
                Tagged::Newtype(7),
                Tagged::Tuple(1, "two"),
                Tagged::Struct {
                    b: vec![3, 2, 1],
                    a: "first",
                },
            ],
            escaped: "line1\n\"quoted\"\r\t\\\u{0008}\u{000c}",
            numbers: (i64::MIN, u64::MAX, 0.0, -3.5),
            nil: None,
        };

        let streamed = to_canonical_json_vec(&sample).expect("stream canonical");
        let expected = canonical_json(&serde_json::to_value(&sample).expect("to_value"));
        assert_eq!(std::str::from_utf8(&streamed).unwrap(), expected);

        let mut prefixed = b"HDR:".to_vec();
        write_canonical_json(&sample, &mut prefixed).expect("write into buffer");
        assert_eq!(&prefixed[..4], b"HDR:");
        assert_eq!(std::str::from_utf8(&prefixed[4..]).unwrap(), expected);
    }

    #[test]
    fn streaming_canonical_enforces_128_nesting_depth_limit() {
        fn nested_array(depth: usize) -> Value {
            let mut value = json!(0);
            for _ in 0..depth {
                value = Value::Array(vec![value]);
            }
            value
        }

        fn nested_object(depth: usize) -> Value {
            let mut value = json!(0);
            for _ in 0..depth {
                let mut map = serde_json::Map::new();
                map.insert("a".into(), value);
                value = Value::Object(map);
            }
            value
        }

        for (label, ok_val, too_deep_val) in [
            ("array", nested_array(127), nested_array(128)),
            ("object", nested_object(127), nested_object(128)),
        ] {
            let bytes = to_canonical_json_vec(&ok_val)
                .unwrap_or_else(|err| panic!("{label} depth 127 should succeed: {err}"));
            let parsed: Value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|err| panic!("{label} depth 127 must parse in serde_json: {err}"));
            assert_eq!(parsed, ok_val, "{label} roundtrip");

            let err = to_canonical_json_vec(&too_deep_val).expect_err("depth 128 must fail");
            assert_eq!(err, CanonicalJsonError::RecursionLimitExceeded, "{label}");
        }
    }
}
