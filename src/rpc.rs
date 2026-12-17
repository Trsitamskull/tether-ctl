use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: &str = "1.0";
pub const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;

pub const ERR_PARSE: i64 = -32700;
pub const ERR_INVALID_REQUEST: i64 = -32600;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_INVALID_PARAMS: i64 = -32602;
pub const ERR_UNAUTHORIZED: i64 = -32001;
pub const ERR_FORBIDDEN: i64 = -32002;
pub const ERR_OP_FAILED: i64 = -32003;

/// Line-delimited JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcRequest {
    pub fn new(id: impl Into<Value>, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: id.into(),
            method: method.into(),
            params,
        }
    }
}

/// Line-delimited JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// Structured JSON-RPC 2.0 error object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }

    pub fn err_with_data(
        id: Value,
        code: i64,
        message: impl Into<String>,
        data: Value,
    ) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
                data: Some(data),
            }),
        }
    }
}

/// Parameters required by the mandatory initial `hello` handshake.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol_version: String,
    pub token: String,
}

/// Encode any serializable JSON-RPC message as a single newline-terminated frame.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>> {
    let mut line = serde_json::to_string(msg).context("Error serializando trama JSON-RPC")?;
    if line.len() >= MAX_RPC_LINE_BYTES {
        bail!("Trama JSON-RPC excede el límite de {} bytes", MAX_RPC_LINE_BYTES);
    }
    line.push('\n');
    Ok(line.into_bytes())
}

/// Decode and validate an incoming JSON-RPC 2.0 request line.
pub fn decode_request(line: &str) -> std::result::Result<RpcRequest, Box<RpcResponse>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(Box::new(RpcResponse::err(
            Value::Null,
            ERR_INVALID_REQUEST,
            "Trama JSON-RPC vacía",
        )));
    }
    if trimmed.len() > MAX_RPC_LINE_BYTES {
        return Err(Box::new(RpcResponse::err(
            Value::Null,
            ERR_INVALID_REQUEST,
            "Trama JSON-RPC excede tamaño máximo permitido",
        )));
    }
    let req: RpcRequest = serde_json::from_str(trimmed).map_err(|e| {
        Box::new(RpcResponse::err(
            Value::Null,
            ERR_PARSE,
            format!("JSON inválido: {e}"),
        ))
    })?;
    if req.jsonrpc != "2.0" || req.method.trim().is_empty() {
        return Err(Box::new(RpcResponse::err(
            req.id,
            ERR_INVALID_REQUEST,
            "Se requiere jsonrpc=\"2.0\" y un método no vacío",
        )));
    }
    Ok(req)
}

/// Decode a JSON-RPC 2.0 response line.
pub fn decode_response(line: &str) -> Result<RpcResponse> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        bail!("Respuesta JSON-RPC vacía");
    }
    if trimmed.len() > MAX_RPC_LINE_BYTES {
        bail!("Respuesta JSON-RPC excede límite máximo");
    }
    let resp: RpcResponse =
        serde_json::from_str(trimmed).context("Error parseando respuesta JSON-RPC")?;
    if resp.jsonrpc != "2.0" {
        bail!("Versión JSON-RPC inesperada: {}", resp.jsonrpc);
    }
    Ok(resp)
}

/// Constant-time token comparison to avoid timing side channels.
pub fn constant_time_token_eq(expected: &str, candidate: &str) -> bool {
    let a = expected.as_bytes();
    let b = candidate.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Resolve the control agent shared token strictly from environment variable or OS keyring.
/// Never reads from `tether.toml` and never logs the secret.
pub fn resolve_agent_token(env_name: &str) -> Result<String> {
    if let Ok(val) = std::env::var(env_name) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    if let Ok(entry) = keyring::Entry::new("tetherctl", env_name)
        && let Ok(secret) = entry.get_password()
    {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    bail!(
        "No se encontró el token del agente en la variable de entorno '{env_name}' ni en el keyring del SO (servicio 'tetherctl', cuenta '{env_name}')."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_rpc_framing_roundtrip_and_errors() {
        let req = RpcRequest::new(
            1,
            "hello",
            serde_json::json!({
                "protocol_version": PROTOCOL_VERSION,
                "token": "tok-123"
            }),
        );
        let bytes = encode_frame(&req).unwrap();
        assert!(bytes.ends_with(b"\n"));
        let text = String::from_utf8(bytes).unwrap();
        let decoded = decode_request(&text).unwrap();
        assert_eq!(decoded.method, "hello");
        assert_eq!(decoded.id, Value::from(1));

        let resp = RpcResponse::ok(Value::from(1), serde_json::json!({"ok": true}));
        let resp_line = String::from_utf8(encode_frame(&resp).unwrap()).unwrap();
        let parsed = decode_response(&resp_line).unwrap();
        assert!(parsed.error.is_none());
        assert_eq!(parsed.result.unwrap()["ok"], true);
    }

    #[test]
    fn rejects_malformed_requests_and_validates_tokens() {
        let bad_json = decode_request("{not-json\n").unwrap_err();
        assert_eq!(bad_json.error.unwrap().code, ERR_PARSE);

        let wrong_ver = decode_request(r#"{"jsonrpc":"1.0","id":2,"method":"status"}"#).unwrap_err();
        assert_eq!(wrong_ver.error.unwrap().code, ERR_INVALID_REQUEST);

        assert!(constant_time_token_eq("secret-token-abc", "secret-token-abc"));
        assert!(!constant_time_token_eq("secret-token-abc", "secret-token-abd"));
        assert!(!constant_time_token_eq("secret-token-abc", "short"));
    }
}
