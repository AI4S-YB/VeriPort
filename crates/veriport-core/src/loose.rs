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

/// 一串名字：`[M1, M2]`、单写一个 `M1`，或者 `"M1, M2"`。写了但为空（`needs:`）等于一个也没有。
pub fn names<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        Many(Vec<Scalar>),
        One(Scalar),
    }
    let text = |scalar| match scalar {
        Scalar::Str(s) => s,
        Scalar::Int(i) => i.to_string(),
        Scalar::Float(f) => f.to_string(),
        Scalar::Bool(b) => b.to_string(),
        Scalar::Null(()) => String::new(),
    };
    let listed: Vec<String> = match Names::deserialize(d)? {
        Names::Many(all) => all.into_iter().map(text).collect(),
        Names::One(one) => text(one).split([',', '，', '、']).map(str::to_string).collect(),
    };
    let mut names: Vec<String> = Vec::new();
    for name in listed.iter().map(|name| name.trim()).filter(|name| !name.is_empty()) {
        if !names.iter().any(|have| have == name) {
            names.push(name.to_string());
        }
    }
    Ok(Some(names))
}
