//! JSON-RPC framing for the stdio transport: newline-delimited JSON, one message
//! per line, responses written with a trailing newline. Matches MCPStdio in the
//! Swift implementation.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

pub const PARSE_ERROR: i64 = -32700;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

pub fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

pub fn result_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

/// Serve newline-delimited JSON-RPC: read each line, hand it to `handle`, write the
/// response when there is one. Notifications (no id) produce nothing.
pub fn serve(
    reader: impl BufRead,
    mut writer: impl Write,
    mut handle: impl FnMut(Value) -> Option<Value>,
) -> std::io::Result<()> {
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(m) => m,
            Err(_) => {
                let response = error_response(Value::Null, PARSE_ERROR, "parse error");
                writeln!(writer, "{}", serde_json::to_string(&response).unwrap())?;
                writer.flush()?;
                continue;
            }
        };
        if let Some(response) = handle(message) {
            writeln!(writer, "{}", serde_json::to_string(&response).unwrap())?;
            writer.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn newline_delimited_roundtrip() {
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let mut out: Vec<u8> = Vec::new();
        serve(Cursor::new(&input[..]), &mut out, |_msg| {
            Some(result_response(json!(1), json!({"pong": true})))
        })
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.ends_with('\n'));
        let parsed: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(parsed["result"]["pong"], true);
    }

    #[test]
    fn parse_error_is_a_response_not_a_crash() {
        let input = b"not json\n";
        let mut out: Vec<u8> = Vec::new();
        serve(Cursor::new(&input[..]), &mut out, |_msg| None).unwrap();
        let parsed: Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
        assert_eq!(parsed["error"]["code"], PARSE_ERROR);
    }
}
