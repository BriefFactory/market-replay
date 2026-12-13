//! Exact eight-place fixed point. No floating point enters book arithmetic.
use serde_json::Value;

pub const SCALE: i64 = 100_000_000;

pub fn parse(text: &str) -> Result<i64, String> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let mut parts = unsigned.split('.');
    let whole = parts.next().unwrap_or_default();
    let fraction = parts.next().unwrap_or_default();
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 8
        || parts.next().is_some()
        || text.ends_with('.')
    {
        return Err(format!("invalid exact decimal: {text}"));
    }
    let whole: i128 = whole.parse().map_err(|_| "decimal overflow")?;
    let fraction: i128 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().map_err(|_| "decimal overflow")?
    };
    let places = unsigned.split('.').nth(1).map_or(0, str::len);
    let magnitude = whole
        .checked_mul(i128::from(SCALE))
        .and_then(|v| v.checked_add(fraction * 10_i128.pow(8 - places as u32)))
        .ok_or("decimal overflow")?;
    i64::try_from(if negative { -magnitude } else { magnitude })
        .map_err(|_| "decimal overflow".into())
}

pub fn number(value: &Value) -> Result<i64, String> {
    match value {
        Value::String(s) => parse(s),
        Value::Number(n) => parse(&n.to_string()),
        _ => Err("price/quantity must be an exact decimal string or JSON number".into()),
    }
}

pub fn display(value: i128, places: u32) -> String {
    let negative = value < 0;
    let magnitude = value.unsigned_abs();
    let scale = 10_u128.pow(places);
    let mut result = format!(
        "{}{}.{:0width$}",
        if negative { "-" } else { "" },
        magnitude / scale,
        magnitude % scale,
        width = places as usize
    );
    while result.ends_with('0') {
        result.pop();
    }
    if result.ends_with('.') {
        result.pop();
    }
    result
}
