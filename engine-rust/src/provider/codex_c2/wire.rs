use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::{Map, Number, Value};
use std::fmt;
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Strict;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value without duplicate object keys")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Strict(Value::Bool(v)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Strict(Value::Number(Number::from(v))))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Strict(Value::Number(Number::from(v))))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Number::from_f64(v).map(|n| Strict(Value::Number(n))).ok_or_else(|| E::custom("invalid number"))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Strict(Value::String(v.to_owned())))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(Strict(Value::String(v)))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        Strict::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element::<Strict>()? {
            out.push(item.0);
        }
        Ok(Strict(Value::Array(out)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = Map::new();
        while let Some((key, value)) = map.next_entry::<String, Strict>()? {
            if out.contains_key(&key) {
                return Err(de::Error::custom("duplicate object key"));
            }
            out.insert(key, value.0);
        }
        Ok(Strict(Value::Object(out)))
    }
}

/// Parse one JSON value for the synthetic tool args with the same duplicate-key refusal as
/// `parse_line` (G2E-M2, ARCH §3.1). The string length cap is checked by the caller.
pub(crate) fn parse_strict_value(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str::<Strict>(text).map(|Strict(value)| value)
}

/// Header-only routing. Params are skipped as IgnoredAny: no Value, string copy, schema
/// inspection, UI, or diagnostic payload is produced for the two internal-only notifications.
pub(super) fn internal_notification(bytes: &[u8]) -> Result<Option<usize>, serde_json::Error> {
    struct Header {
        method: Option<String>,
        has_id: bool,
        extra: bool,
        version: Option<String>,
    }
    impl<'de> Deserialize<'de> for Header {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Header;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON-RPC object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Header, A::Error> {
                    let mut keys = std::collections::BTreeSet::new();
                    let mut h = Header { method: None, has_id: false, extra: false, version: None };
                    while let Some(k) = map.next_key::<String>()? {
                        if !keys.insert(k.clone()) {
                            return Err(de::Error::custom("duplicate envelope field"));
                        }
                        match k.as_str() {
                            "method" => h.method = Some(map.next_value()?),
                            "id" => {
                                h.has_id = true;
                                map.next_value::<de::IgnoredAny>()?;
                            }
                            "params" => {
                                map.next_value::<de::IgnoredAny>()?;
                            }
                            "jsonrpc" => h.version = Some(map.next_value()?),
                            _ => {
                                h.extra = true;
                                map.next_value::<de::IgnoredAny>()?;
                            }
                        }
                    }
                    Ok(h)
                }
            }
            d.deserialize_map(V)
        }
    }
    let h: Header = serde_json::from_slice(bytes)?;
    if !h.has_id && !h.extra && h.version.as_deref().is_none_or(|v| v == "2.0") {
        Ok(match h.method.as_deref() {
            Some("rawResponse/completed") => Some(0),
            Some("rawResponseItem/completed") => Some(1),
            _ => None,
        })
    } else {
        Ok(None)
    }
}
