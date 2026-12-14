//! 의존성 없는 최소 JSON 파서/직렬화기.
//!
//! 지원 범위: 문자열 escape(`\" \\ \/ \b \f \n \r \t \uXXXX`, 서로게이트 쌍 포함),
//! 숫자(정수/부동소수/지수), 불리언, null, 배열, 객체.

use std::fmt;

const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub enum JsonNumber {
    Int(i64),
    Uint(u64),
    Float(f64),
}

impl JsonNumber {
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            JsonNumber::Int(v) if v >= 0 => Some(v as u64),
            JsonNumber::Uint(v) => Some(v),
            JsonNumber::Int(_) | JsonNumber::Float(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(JsonNumber),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    /// 객체에서 키를 찾는다. 중복 키가 있으면 마지막 값을 사용한다.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => entries
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonValue::Number(n) => n.as_u64(),
            _ => None,
        }
    }

    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out);
        out
    }

    fn write_to(&self, out: &mut String) {
        use std::fmt::Write;

        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(true) => out.push_str("true"),
            JsonValue::Bool(false) => out.push_str("false"),
            JsonValue::Number(JsonNumber::Int(v)) => {
                let _ = write!(out, "{v}");
            }
            JsonValue::Number(JsonNumber::Uint(v)) => {
                let _ = write!(out, "{v}");
            }
            JsonValue::Number(JsonNumber::Float(v)) => {
                if v.is_finite() {
                    let _ = write!(out, "{v}");
                } else {
                    out.push_str("null");
                }
            }
            JsonValue::String(s) => write_escaped_string(s, out),
            JsonValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_to(out);
                }
                out.push(']');
            }
            JsonValue::Object(entries) => {
                out.push('{');
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_escaped_string(key, out);
                    out.push(':');
                    value.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

pub fn write_escaped_string(text: &str, out: &mut String) {
    use std::fmt::Write;

    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (위치 {}바이트)", self.message, self.offset)
    }
}

impl std::error::Error for JsonError {}

pub fn parse(input: &str) -> Result<JsonValue, JsonError> {
    let mut parser = Parser {
        input,
        bytes: input.as_bytes(),
        pos: 0,
    };
    parser.skip_whitespace();
    let value = parser.parse_value(0)?;
    parser.skip_whitespace();
    if parser.pos != parser.bytes.len() {
        return Err(parser.error_at(parser.pos, "JSON 끝에 불필요한 데이터가 있습니다."));
    }
    Ok(value)
}

struct Parser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn error_at(&self, offset: usize, message: &str) -> JsonError {
        JsonError {
            offset,
            message: message.to_string(),
        }
    }

    fn error(&self, message: &str) -> JsonError {
        self.error_at(self.pos, message)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.error("JSON 중첩 깊이가 허용 한도를 초과했습니다."));
        }
        let Some(b) = self.peek() else {
            return Err(self.error("JSON 값이 예상되는 위치에서 끝났습니다."));
        };
        match b {
            b'{' => self.parse_object(depth),
            b'[' => self.parse_array(depth),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.parse_literal("true", JsonValue::Bool(true)),
            b'f' => self.parse_literal("false", JsonValue::Bool(false)),
            b'n' => self.parse_literal("null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.error("JSON 값이 올바르지 않습니다.")),
        }
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, JsonError> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(self.error("JSON 리터럴이 올바르지 않습니다."))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(self.error("객체의 키는 문자열이어야 합니다."));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.peek() != Some(b':') {
                return Err(self.error("객체 키 뒤에 ':'가 필요합니다."));
            }
            self.pos += 1;
            self.skip_whitespace();
            let value = self.parse_value(depth + 1)?;
            entries.push((key, value));
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_whitespace();
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(self.error("객체가 닫히지 않았거나 ','가 필요합니다.")),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            self.skip_whitespace();
            let value = self.parse_value(depth + 1)?;
            items.push(value);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_whitespace();
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(self.error("배열이 닫히지 않았거나 ','가 필요합니다.")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        // 현재 위치는 '"' 이어야 한다.
        self.pos += 1;
        let mut out = String::new();
        let mut chunk_start = self.pos;
        loop {
            let Some(b) = self.peek() else {
                return Err(self.error("문자열이 끝나지 않았습니다."));
            };
            match b {
                b'"' => {
                    out.push_str(&self.input[chunk_start..self.pos]);
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(&self.input[chunk_start..self.pos]);
                    self.pos += 1;
                    self.parse_escape(&mut out)?;
                    chunk_start = self.pos;
                }
                0x00..=0x1F => {
                    return Err(self.error("문자열에 이스케이프되지 않은 제어 문자가 있습니다."));
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
    }

    fn parse_escape(&mut self, out: &mut String) -> Result<(), JsonError> {
        let Some(esc) = self.peek() else {
            return Err(self.error("문자열 이스케이프가 중간에 끝났습니다."));
        };
        self.pos += 1;
        match esc {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{0008}'),
            b'f' => out.push('\u{000C}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let first = self.parse_hex4()?;
                let code_point: u32 = if (0xD800..=0xDBFF).contains(&first) {
                    // 높은 서로게이트 뒤에는 반드시 낮은 서로게이트(\uXXXX)가 와야 한다.
                    if self.peek() != Some(b'\\') || self.bytes.get(self.pos + 1) != Some(&b'u') {
                        return Err(self.error("유니코드 서로게이트 쌍이 올바르지 않습니다."));
                    }
                    self.pos += 2;
                    let second = self.parse_hex4()?;
                    if !(0xDC00..=0xDFFF).contains(&second) {
                        return Err(self.error("유니코드 서로게이트 쌍이 올바르지 않습니다."));
                    }
                    0x10000 + (((first as u32) - 0xD800) << 10) + ((second as u32) - 0xDC00)
                } else if (0xDC00..=0xDFFF).contains(&first) {
                    return Err(self.error("단독 낮은 서로게이트는 허용되지 않습니다."));
                } else {
                    first as u32
                };
                let ch = char::from_u32(code_point)
                    .ok_or_else(|| self.error("유니코드 문자 값을 해석할 수 없습니다."))?;
                out.push(ch);
            }
            _ => return Err(self.error("지원하지 않는 문자열 이스케이프입니다.")),
        }
        Ok(())
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let Some(b) = self.peek() else {
                return Err(self.error("\\u 이스케이프가 4자리 16진수로 끝나지 않았습니다."));
            };
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(self.error("\\u 이스케이프에 잘못된 16진수가 있습니다.")),
            };
            value = (value << 4) | digit;
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.error_at(start, "숫자 앞자리에 불필요한 0이 있습니다."));
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.error_at(start, "숫자 형식이 올바르지 않습니다.")),
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error_at(start, "소수점 뒤에 숫자가 필요합니다."));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error_at(start, "지수 표기에 숫자가 필요합니다."));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        let text = &self.input[start..self.pos];
        let number = if is_float {
            let value: f64 = text
                .parse()
                .map_err(|_| self.error_at(start, "숫자를 해석할 수 없습니다."))?;
            if !value.is_finite() {
                return Err(self.error_at(start, "숫자 범위를 벗어났습니다."));
            }
            JsonNumber::Float(value)
        } else if let Ok(value) = text.parse::<i64>() {
            JsonNumber::Int(value)
        } else if text.starts_with('-') {
            return Err(self.error_at(start, "정수 범위를 벗어났습니다."));
        } else if let Ok(value) = text.parse::<u64>() {
            JsonNumber::Uint(value)
        } else {
            return Err(self.error_at(start, "정수 범위를 벗어났습니다."));
        };
        Ok(JsonValue::Number(number))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unicode_escapes_including_korean_and_surrogate_pairs() {
        let value = parse(r#""\uD55C\uAE00 \uD83D\uDE00""#).unwrap();
        assert_eq!(value, JsonValue::String("한글 😀".to_string()));

        // 리터럴 UTF-8과 이스케이프 혼합
        let value = parse("\"한글 \\uAE00 \\uD83D\\uDE00\"").unwrap();
        assert_eq!(value, JsonValue::String("한글 글 😀".to_string()));
    }

    #[test]
    fn parses_string_escapes() {
        let value = parse(r#""a\"b\\c\/d\be\ff\ng\rh\ti""#).unwrap();
        assert_eq!(
            value,
            JsonValue::String("a\"b\\c/d\u{8}e\u{c}f\ng\rh\ti".to_string())
        );
    }

    #[test]
    fn rejects_invalid_surrogates_and_escapes() {
        assert!(parse(r#""\uD83D""#).is_err()); // 단독 높은 서로게이트
        assert!(parse(r#""\uDE00""#).is_err()); // 단독 낮은 서로게이트
        assert!(parse(r#""\uD83D\u0041""#).is_err()); // 낮은 서로게이트가 아님
        assert!(parse(r#""\uD83Dx""#).is_err());
        assert!(parse(r#""\x""#).is_err());
        assert!(parse(r#""\u12G4""#).is_err());
        assert!(parse("\"line\nbreak\"").is_err()); // 이스케이프되지 않은 제어 문자
    }

    #[test]
    fn parses_containers_and_literals() {
        let value = parse(
            r#" { "a": [1, -2, 3.5, 1e3, true, false, null], "b": {"c": "d"}, "empty": [], "obj": {} } "#,
        )
        .unwrap();
        assert!(matches!(value, JsonValue::Object(_)));
        let arr = value.get("a").unwrap().as_array().unwrap();
        assert_eq!(arr.len(), 7);
        assert_eq!(arr[0].as_u64(), Some(1));
        assert_eq!(arr[2], JsonValue::Number(JsonNumber::Float(3.5)));
        assert_eq!(arr[4].as_bool(), Some(true));
        assert_eq!(value.get("b").and_then(|v| v.get("c")).and_then(|v| v.as_str()), Some("d"));
        assert_eq!(value.get("empty").and_then(|v| v.as_array()).map(|a| a.len()), Some(0));
        assert!(value.get("missing").is_none());
    }

    #[test]
    fn parses_numbers_strictly() {
        assert_eq!(parse("0").unwrap().as_u64(), Some(0));
        assert_eq!(parse("-42").unwrap().as_u64(), None);
        assert_eq!(parse("18446744073709551615").unwrap().as_u64(), Some(u64::MAX));
        assert!(parse("01").is_err());
        assert!(parse("-").is_err());
        assert!(parse("+1").is_err());
        assert!(parse(".5").is_err());
        assert!(parse("1.").is_err());
        assert!(parse("1e").is_err());
        assert!(parse("1e+").is_err());
        assert!(parse("1e9999").is_err());
        assert!(parse("18446744073709551616").is_err());
        assert!(parse("1.5").unwrap().as_u64().is_none()); // 정수가 아닌 값은 u64가 아님
    }

    #[test]
    fn rejects_malformed_documents() {
        assert!(parse("").is_err());
        assert!(parse("{").is_err());
        assert!(parse("[1,]").is_err());
        assert!(parse(r#"{"a":1,}"#).is_err());
        assert!(parse(r#"{"a" 1}"#).is_err());
        assert!(parse("[1 2]").is_err());
        assert!(parse("true false").is_err());
        assert!(parse("nul").is_err());
        assert!(parse("1 trailing").is_err());
        // 중첩 깊이 제한
        let deep = format!("{}0{}", "[".repeat(MAX_DEPTH + 5), "]".repeat(MAX_DEPTH + 5));
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn serializes_and_roundtrips_strings() {
        let original = "한글 \"따옴표\" \\ 역슬래시\n줄바꿈\t탭 😀 \u{0001}";
        let value = JsonValue::String(original.to_string());
        let text = value.to_json_string();
        assert!(text.starts_with('"'));
        assert!(text.contains("\\u0001"));
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed, value);
    }

    #[test]
    fn serializes_objects_and_arrays() {
        let value = JsonValue::Object(vec![
            ("s".to_string(), JsonValue::String("값".to_string())),
            (
                "n".to_string(),
                JsonValue::Number(JsonNumber::Uint(42)),
            ),
            (
                "a".to_string(),
                JsonValue::Array(vec![JsonValue::Bool(true), JsonValue::Null]),
            ),
        ]);
        let text = value.to_json_string();
        assert_eq!(text, r#"{"s":"값","n":42,"a":[true,null]}"#);
        // 작은 양의 정수는 파싱 시 Int로 복원된다.
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed.get("s").and_then(|v| v.as_str()), Some("값"));
        assert_eq!(parsed.get("n").and_then(|v| v.as_u64()), Some(42));
        assert_eq!(
            parsed.get("a").and_then(|v| v.as_array()),
            Some(
                [
                    JsonValue::Bool(true),
                    JsonValue::Null
                ]
                .as_slice()
            )
        );
    }
}
