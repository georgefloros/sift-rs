//! Queries that behave like MongoDB, compiled once.
//!
//! [`crate::sift`] is lenient: `"12"` equals `12` and `"012"`, and `$and` next to `$or` means *or*. A [`Filter`] follows
//! MongoDB instead, so use it when a wrong match matters:
//!
//! - everything at one level must match, also `$and` next to `$or`;
//! - values of different types are never equal, and never greater or less;
//! - `$ne`, `$nin` and `$not` are the exact opposite of `$eq`, `$in` and the inner test, also for missing fields and arrays;
//! - a mistake anywhere in the query is an error of [`Filter::parse`], and matching can't fail;
//! - `$where` is refused: a filter never runs code.
//!
//! One addition: JSON has no dates, so `$gt`, `$gte`, `$lt` and `$lte` compare two RFC 3339 strings as moments in time.
//!
//! ```rust
//! use serde_json::json;
//! use sift_rs::strict::Filter;
//!
//! let f = Filter::parse(&json!({"level": "ERROR", "$or": [{"text": {"$regex": "timeout", "$options": "i"}}, {"code": {"$gte": 500}}]})).unwrap();
//! assert!(f.matches(&json!({"level": "ERROR", "text": "Timeout after 30s"})));
//! assert!(!f.matches(&json!({"level": "INFO", "code": 503})));
//! ```
//!
//! The tree is public, so a program can translate a query to another language.
use crate::{SiftError, SiftResult};
use chrono::{DateTime, FixedOffset};
use regex::Regex;
use serde_json::{Map, Value};
use std::cmp::Ordering;

/// A parsed query.
#[derive(Debug, Clone)]
pub enum Filter {
    /// Every part matches; no parts = everything matches
    All(Vec<Filter>),
    /// At least one part matches
    Any(Vec<Filter>),
    /// No part matches
    None(Vec<Filter>),
    /// The value at a dotted path passes every test
    Field(String, Vec<Test>),
}

/// A test of the value of one field.
#[derive(Debug, Clone)]
pub enum Test {
    Eq(Value),
    Ne(Value),
    Gt(Value),
    Gte(Value),
    Lt(Value),
    Lte(Value),
    In(Vec<Value>),
    Nin(Vec<Value>),
    All(Vec<Value>),
    Exists(bool),
    /// `as_str()` has the options in front, for example `(?i)timeout`
    Regex(Regex),
    Not(Vec<Test>),
    Size(u64),
    /// Divisor and remainder
    Mod(i64, i64),
    /// Names of types, one of them is enough
    Type(Vec<String>),
    /// Tests of one element of an array
    ElemMatch(Element),
}

/// What `$elemMatch` asks of an element: the element itself, or its fields.
#[derive(Debug, Clone)]
pub enum Element {
    Value(Vec<Test>),
    Fields(Box<Filter>),
}

const TYPES: [&str; 9] = ["null", "bool", "number", "int", "long", "double", "string", "array", "object"];

fn invalid<T>(text: String) -> SiftResult<T> {
    Err(SiftError::InvalidQuery(text))
}

fn list(op: &str, v: &Value) -> SiftResult<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        _ => invalid(format!("{op} needs an array")),
    }
}

fn is_operators(o: &Map<String, Value>) -> bool {
    o.keys().any(|k| k.starts_with('$'))
}

impl Filter {
    pub fn parse(query: &Value) -> SiftResult<Filter> {
        let Value::Object(o) = query else {
            return invalid("a query is an object, for example {\"level\": \"ERROR\"}".into());
        };
        let mut parts = vec![];
        for (key, value) in o {
            let group = || -> SiftResult<Vec<Filter>> {
                match list(key, value)?.as_slice() {
                    [] => invalid(format!("{key} needs at least one query")),
                    queries => queries.iter().map(Filter::parse).collect(),
                }
            };
            parts.push(match key.as_str() {
                "$and" => Filter::All(group()?),
                "$or" => Filter::Any(group()?),
                "$nor" => Filter::None(group()?),
                "$not" => return invalid("$not belongs inside a field; around whole queries use $nor: [query]".into()),
                "$where" => return invalid("$where is not supported: a filter does not run code".into()),
                k if k.starts_with('$') => return invalid(format!("unknown operator {k}; at this level: $and, $or, $nor or the name of a field")),
                "" => return invalid("the name of a field is empty".into()),
                _ => Filter::Field(key.clone(), tests(key, value)?),
            });
        }
        Ok(if parts.len() == 1 { parts.remove(0) } else { Filter::All(parts) })
    }

    pub fn matches(&self, doc: &Value) -> bool {
        match self {
            Filter::All(f) => f.iter().all(|f| f.matches(doc)),
            Filter::Any(f) => f.iter().any(|f| f.matches(doc)),
            Filter::None(f) => !f.iter().any(|f| f.matches(doc)),
            Filter::Field(path, tests) => {
                let mut found = vec![];
                values(doc, path, &mut found);
                tests.iter().all(|t| t.passes(&found))
            }
        }
    }
}

/// The tests of a field: `{"$gte": 1, "$lt": 5}`, or a value to be equal to.
fn tests(field: &str, value: &Value) -> SiftResult<Vec<Test>> {
    let o = match value {
        Value::Object(o) if is_operators(o) => o,
        _ => return Ok(vec![Test::Eq(value.clone())]),
    };
    if let Some(k) = o.keys().find(|k| !k.starts_with('$')) {
        return invalid(format!("{field}: \"{k}\" is next to operators; write \"{field}.{k}\" as its own field"));
    }
    if o.contains_key("$options") && !o.contains_key("$regex") {
        return invalid(format!("{field}: $options needs $regex"));
    }
    o.iter().filter(|(op, _)| *op != "$options").map(|(op, v)| test(field, op, v, o.get("$options"))).collect()
}

fn test(field: &str, op: &str, v: &Value, options: Option<&Value>) -> SiftResult<Test> {
    let int = |v: &Value| v.as_i64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64));
    Ok(match op {
        "$eq" => Test::Eq(v.clone()),
        "$ne" => Test::Ne(v.clone()),
        "$gt" => Test::Gt(v.clone()),
        "$gte" => Test::Gte(v.clone()),
        "$lt" => Test::Lt(v.clone()),
        "$lte" => Test::Lte(v.clone()),
        "$in" => Test::In(list(op, v)?),
        "$nin" => Test::Nin(list(op, v)?),
        "$all" => Test::All(list(op, v)?),
        "$exists" => match v {
            Value::Bool(b) => Test::Exists(*b),
            _ => return invalid(format!("{field}: $exists needs true or false")),
        },
        "$regex" => {
            let Value::String(pattern) = v else {
                return invalid(format!("{field}: $regex needs a text"));
            };
            let flags = match options {
                None => "",
                Some(Value::String(s)) if s.chars().all(|c| "imsx".contains(c)) => s,
                Some(_) => return invalid(format!("{field}: $options can have i, m, s and x")),
            };
            let pattern = if flags.is_empty() { pattern.clone() } else { format!("(?{flags}){pattern}") };
            Test::Regex(Regex::new(&pattern).map_err(|e| SiftError::InvalidQuery(format!("{field}: $regex: {e}")))?)
        }
        "$not" => match v {
            Value::Object(o) if is_operators(o) => Test::Not(tests(field, v)?),
            _ => return invalid(format!("{field}: $not needs an operator, for example {{\"$not\": {{\"$regex\": \"x\"}}}}; for a value use $ne")),
        },
        "$size" => match v.as_u64() {
            Some(n) => Test::Size(n),
            None => return invalid(format!("{field}: $size needs a whole number")),
        },
        "$mod" => match list(op, v)?.as_slice() {
            [d, r] => match (int(d), int(r)) {
                (Some(d), Some(r)) if d != 0 => Test::Mod(d, r),
                _ => return invalid(format!("{field}: $mod needs [divisor, remainder], two whole numbers, and the divisor is not 0")),
            },
            _ => return invalid(format!("{field}: $mod needs [divisor, remainder]")),
        },
        "$type" => {
            let names: Vec<Value> = if v.is_array() { list(op, v)? } else { vec![v.clone()] };
            let name = |v: &Value| match v.as_str() {
                Some("boolean") => Ok("bool".to_string()),
                Some(s) if TYPES.contains(&s) => Ok(s.to_string()),
                _ => invalid(format!("{field}: $type needs one of {}", TYPES.join(", "))),
            };
            Test::Type(names.iter().map(name).collect::<SiftResult<_>>()?)
        }
        "$elemMatch" => match v {
            Value::Object(o) if is_operators(o) && !o.keys().any(|k| ["$and", "$or", "$nor"].contains(&k.as_str())) => {
                Test::ElemMatch(Element::Value(tests(field, v)?))
            }
            Value::Object(_) => Test::ElemMatch(Element::Fields(Box::new(Filter::parse(v)?))),
            _ => return invalid(format!("{field}: $elemMatch needs an object")),
        },
        "$where" => return invalid("$where is not supported: a filter does not run code".into()),
        _ => return invalid(format!("{field}: unknown operator {op}")),
    })
}

/// The values at a dotted path. An array on the way stands for each of its elements; nothing = the field is missing.
fn values<'a>(v: &'a Value, path: &str, out: &mut Vec<&'a Value>) {
    let (key, rest) = path.split_once('.').map_or((path, None), |(k, r)| (k, Some(r)));
    let down = |v: &'a Value, out: &mut Vec<&'a Value>| match rest {
        Some(r) => values(v, r, out),
        None => out.push(v),
    };
    match v {
        Value::Object(o) => {
            if let Some(v) = o.get(key) {
                down(v, out);
            }
        }
        Value::Array(a) => {
            if let Some(v) = key.parse::<usize>().ok().and_then(|i| a.get(i)) {
                down(v, out);
            }
            for v in a.iter().filter(|v| v.is_object()) {
                values(v, path, out);
            }
        }
        _ => {}
    }
}

impl Test {
    fn passes(&self, found: &[&Value]) -> bool {
        // an array matches as a whole or with one of its elements
        let any = |ok: &dyn Fn(&Value) -> bool| found.iter().any(|v| ok(v) || v.as_array().is_some_and(|a| a.iter().any(ok)));
        let eq = |x: &Value| any(&|v| equal(v, x)) || (x.is_null() && found.is_empty());
        let order = |x: &Value, ok: fn(Ordering) -> bool| any(&|v| compare(v, x).is_some_and(ok));
        match self {
            Test::Eq(x) => eq(x),
            Test::Ne(x) => !eq(x),
            Test::In(xs) => xs.iter().any(eq),
            Test::Nin(xs) => !xs.iter().any(eq),
            Test::All(xs) => !xs.is_empty() && xs.iter().all(eq),
            Test::Gt(x) => order(x, Ordering::is_gt),
            Test::Gte(x) => order(x, Ordering::is_ge),
            Test::Lt(x) => order(x, Ordering::is_lt),
            Test::Lte(x) => order(x, Ordering::is_le),
            Test::Exists(b) => found.is_empty() != *b,
            Test::Regex(r) => any(&|v| v.as_str().is_some_and(|s| r.is_match(s))),
            Test::Not(tests) => !tests.iter().all(|t| t.passes(found)),
            Test::Size(n) => found.iter().any(|v| v.as_array().is_some_and(|a| a.len() as u64 == *n)),
            Test::Mod(d, r) => any(&|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).is_some_and(|n| n.checked_rem(*d) == Some(*r))),
            Test::Type(names) => any(&|v| names.iter().any(|n| is_type(v, n))),
            Test::ElemMatch(e) => found.iter().filter_map(|v| v.as_array()).flatten().any(|v| match e {
                Element::Value(tests) => tests.iter().all(|t| t.passes(&[v])),
                Element::Fields(f) => v.is_object() && f.matches(v),
            }),
        }
    }
}

fn is_type(v: &Value, name: &str) -> bool {
    match v {
        Value::Null => name == "null",
        Value::Bool(_) => name == "bool",
        Value::Number(n) => name == "number" || if n.is_f64() { name == "double" } else { name == "int" || name == "long" },
        Value::String(_) => name == "string",
        Value::Array(_) => name == "array",
        Value::Object(_) => name == "object",
    }
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(_), Value::Number(_)) => compare(a, b) == Some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| equal(a, b))),
        _ => a == b,
    }
}

/// `None` = values that have no order, for example a number and a text.
fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => match (a.as_i64(), b.as_i64()) {
            (Some(a), Some(b)) => Some(a.cmp(&b)),
            _ => a.as_f64()?.partial_cmp(&b.as_f64()?),
        },
        (Value::String(a), Value::String(b)) => {
            let time = |s: &str| DateTime::<FixedOffset>::parse_from_rfc3339(s).ok();
            Some(match (time(a), time(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => a.cmp(b),
            })
        }
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        _ => None,
    }
}
