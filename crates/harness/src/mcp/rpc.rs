use serde::Deserialize;
use serde_json::{Value, json};

pub(super) struct Error {
    code: i32,
    message: &'static str,
    data: Option<Value>,
}

impl Error {
    const fn standard(code: i32, message: &'static str) -> Self {
        Self {
            code,
            message,
            data: None,
        }
    }

    const PARSE: Self = Self::standard(-32700, "Parse error");
    pub const INVALID_REQUEST: Self = Self::standard(-32600, "Invalid Request");
    pub const METHOD: Self = Self::standard(-32601, "Method not found");
    pub const PARAMS: Self = Self::standard(-32602, "Invalid params");
    pub const NOT_INITIALIZED: Self = Self::standard(-32002, "Server not initialized");

    pub fn binding(app: &skill_issue_application::ApplicationError) -> Self {
        Self {
            code: -32000,
            message: "Session binding conflict",
            data: Some(super::error_envelope(app)),
        }
    }

    pub fn reply(self, id: Value) -> Value {
        let mut error = json!({"code": self.code, "message": self.message});
        if let Some(data) = self.data {
            error["data"] = data;
        }
        json!({"jsonrpc": "2.0", "id": id, "error": error})
    }
}

#[derive(Deserialize)]
pub(super) struct Request {
    jsonrpc: String,
    pub method: String,
    #[serde(default, deserialize_with = "present")]
    pub id: Option<Value>,
    #[serde(default = "empty_params")]
    pub params: Value,
}

fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

fn empty_params() -> Value {
    json!({})
}

pub(super) fn decode(line: &[u8]) -> Result<Request, Error> {
    let value: Value = serde_json::from_slice(line).map_err(|_| Error::PARSE)?;
    let request: Request = serde_json::from_value(value).map_err(|_| Error::INVALID_REQUEST)?;
    if request.jsonrpc != "2.0" || !valid_id(request.id.as_ref()) {
        return Err(Error::INVALID_REQUEST);
    }
    if !(request.params.is_object() || request.params.is_array()) {
        return Err(Error::INVALID_REQUEST);
    }
    Ok(request)
}

fn valid_id(id: Option<&Value>) -> bool {
    match id {
        None | Some(Value::Null | Value::String(_)) => true,
        Some(Value::Number(number)) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}
