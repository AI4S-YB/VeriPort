//! 宽松的反序列化：这些文件由 Agent 和人手写，`version: 2.7`、`stage:`（空值）
//! 这类写法不应该让整个文件解析失败。

use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
#[serde(untagged)]
enum Scalar {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Null(()),
}

pub fn string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Scalar::deserialize(d)? {
        Scalar::Str(s) => s.trim().to_string(),
        Scalar::Int(i) => i.to_string(),
        Scalar::Float(f) => f.to_string(),
        Scalar::Bool(b) => b.to_string(),
        Scalar::Null(()) => String::new(),
    })
}

pub fn count<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(match Scalar::deserialize(d)? {
        Scalar::Int(i) => i.max(0) as u64,
        Scalar::Float(f) if f > 0.0 => f as u64,
        Scalar::Str(s) => s.trim().replace([',', '_'], "").parse().unwrap_or(0),
        _ => 0,
    })
}
