//! JSON-RPC 2.0 as ACP carries it over stdio: one message per line, no batches. What the agent
//! writes is untrusted: a line that is no message of ours is dropped, never answered with a guess.

use serde_json::{Map, Value, json};

/// A JSON-RPC error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// `session/new` before `authenticate` (the spec's `auth_required`).
pub const AUTH_REQUIRED: i64 = -32000;
/// A method the client does not offer (an unadvertised `fs/*` or `terminal/*`).
pub const METHOD_NOT_FOUND: i64 = -32601;

/// One line from the agent.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// The answer to a request of ours. Our ids are numbers we minted; any other id is no answer.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// The agent asks the client something; the answer goes back with `id` as it came.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Reads one line; `None` for anything that is not a JSON-RPC message (a log line on stdout, half
/// a line, an array).
pub fn parse(line: &str) -> Option<Incoming> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let Value::Object(msg) = serde_json::from_str::<Value>(line).ok()? else { return None };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    match (msg.get("id"), msg.get("method").and_then(Value::as_str)) {
        (Some(id), Some(method)) if !id.is_null() => {
            Some(Incoming::Request { id: id.clone(), method: method.to_owned(), params })
        }
        (None | Some(Value::Null), Some(method)) => {
            Some(Incoming::Notification { method: method.to_owned(), params })
        }
        (Some(id), None) => {
            let id = id.as_u64()?;
            let result = match msg.get("error") {
                Some(Value::Object(e)) => Err(error_of(e)),
                Some(_) => Err(RpcError { code: 0, message: String::new() }),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        _ => None,
    }
}

fn error_of(e: &Map<String, Value>) -> RpcError {
    RpcError {
        code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
        message: e.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
    }
}

/// A request of ours, as one line (without the newline).
pub fn request(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

pub fn notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

/// The answer to the agent's request `id`.
pub fn response(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

pub fn error_response(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_line_is_told_apart() {
        let r = parse(r#"{"jsonrpc":"2.0","id":3,"result":{"sessionId":"s"}}"#);
        assert_eq!(r, Some(Incoming::Response { id: 3, result: Ok(json!({"sessionId": "s"})) }));
        let e = parse(r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32000,"message":"login"}}"#);
        let err = RpcError { code: AUTH_REQUIRED, message: "login".into() };
        assert_eq!(e, Some(Incoming::Response { id: 4, result: Err(err) }));
        let q = parse(r#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission"}"#);
        assert!(matches!(q, Some(Incoming::Request { id, .. }) if id == "p1"));
        let n = parse(r#"{"jsonrpc":"2.0","method":"session/update","params":{"a":1}}"#);
        let note =
            Incoming::Notification { method: "session/update".into(), params: json!({"a": 1}) };
        assert_eq!(n, Some(note));
    }

    #[test]
    fn what_is_no_message_is_dropped() {
        for line in ["", "  ", "starting up...", "[1,2]", "{", r#"{"id":"x","result":1}"#, "{}"] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn lines_out_are_single_line_json() {
        let line = request(1, "initialize", json!({"protocolVersion": 1, "x": "a\nb"}));
        assert!(!line.contains('\n'));
        assert_eq!(
            parse(&response(&json!(7), json!({}))).unwrap(),
            Incoming::Response { id: 7, result: Ok(json!({})) }
        );
        let err = error_response(&json!("q"), METHOD_NOT_FOUND, "no");
        assert!(err.contains("-32601"));
        assert!(notification("session/cancel", json!({"sessionId": "s"})).contains("cancel"));
    }
}
