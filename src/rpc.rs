use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: &str = "1.0";
pub const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
pub const AGENT_TOKEN_FILE_ENV: &str = "TETHER_AGENT_TOKEN_FILE";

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

/// Resolve the control agent shared token strictly from explicit env var, token file env var,
/// or OS keyring. Never reads from `tether.toml` and never logs the secret.
pub fn resolve_agent_token(env_name: &str) -> Result<String> {
    let env_val = std::env::var(env_name).ok();
    let specific_file_env = format!("{env_name}_FILE");
    let file_env_val = std::env::var(&specific_file_env)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var(AGENT_TOKEN_FILE_ENV).ok());

    resolve_agent_token_from_sources(
        env_val.as_deref(),
        file_env_val.as_deref(),
        env_name,
        true,
    )
}

/// Pure helper to resolve the agent token in precedence order:
/// 1) direct `env_val` (`TETHER_AGENT_TOKEN`),
/// 2) file referenced by `file_env_val` (`TETHER_AGENT_TOKEN_FILE`),
/// 3) OS keyring (`allow_keyring = true`).
pub fn resolve_agent_token_from_sources(
    env_val: Option<&str>,
    file_env_val: Option<&str>,
    env_name: &str,
    allow_keyring: bool,
) -> Result<String> {
    if let Some(val) = env_val.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(val.to_string());
    }

    if let Some(raw_path) = file_env_val.map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = crate::config::expand_tilde(raw_path)?;
        let content = std::fs::read_to_string(&expanded).with_context(|| {
            format!(
                "No se pudo leer el archivo de token indicado en {AGENT_TOKEN_FILE_ENV} ({})",
                expanded.display()
            )
        })?;
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!(
                "El archivo de token {} está vacío",
                expanded.display()
            );
        }
        return Ok(trimmed.to_string());
    }

    if allow_keyring
        && let Ok(entry) = keyring::Entry::new("tetherctl", env_name)
        && let Ok(secret) = entry.get_password()
    {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    bail!(
        "No se encontró el token del agente en '{env_name}', en '{AGENT_TOKEN_FILE_ENV}' ni en el keyring del SO (servicio 'tetherctl', cuenta '{env_name}')."
    );
}

/// Validate that a token file exists, is a regular non-empty file, and has strict ACL/permissions
/// (`0600`/`0400` on Unix; no broad user/Everyone ACEs on Windows). Never leaks token contents.
pub fn check_token_file_security(path: &std::path::Path) -> std::result::Result<(), String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            return Err(format!(
                "No se pudo acceder al archivo de token {}: {e}",
                path.display()
            ));
        }
    };
    if !meta.is_file() {
        return Err(format!(
            "La ruta de token {} no es un archivo regular",
            path.display()
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode != 0o600 && mode != 0o400 {
            return Err(format!(
                "Permisos inseguros en {}: {:03o} (se requiere 0600)",
                path.display(),
                mode
            ));
        }
    }

    #[cfg(windows)]
    {
        let out = std::process::Command::new("icacls")
            .arg(path)
            .output()
            .map_err(|e| format!("No se pudo verificar ACL con icacls en {}: {e}", path.display()))?;
        if !out.status.success() {
            return Err(format!(
                "icacls falló al inspeccionar {}",
                path.display()
            ));
        }
        let report = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        for forbidden in ["Everyone", "BUILTIN\\Users", "\\Users:", "Authenticated Users"] {
            if report.contains(forbidden) {
                return Err(format!(
                    "ACL permisiva en {} (contiene entrada '{forbidden}'; restringir a SYSTEM y Administrators)",
                    path.display()
                ));
            }
        }
    }

    let content = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "No se pudo leer el archivo de token {}: {e}",
            path.display()
        )
    })?;
    if content.trim().is_empty() {
        return Err(format!("El archivo de token {} está vacío", path.display()));
    }
    Ok(())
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

    #[test]
    fn resolve_agent_token_reads_token_file_and_prefers_env_var() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-tok-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let tok_file = tmp.join("agent.token");
        let file_secret = "token-desde-archivo-super-secreto";
        std::fs::write(&tok_file, format!("{file_secret}\n")).unwrap();

        // Reads from file when env var is absent.
        let tok_path_str = tok_file.to_string_lossy().to_string();
        let resolved_file = resolve_agent_token_from_sources(
            None,
            Some(&tok_path_str),
            "TETHER_AGENT_TOKEN",
            false,
        )
        .unwrap();
        assert_eq!(resolved_file, file_secret);

        // Env var wins when both are set.
        let resolved_env = resolve_agent_token_from_sources(
            Some("token-desde-env"),
            Some(&tok_path_str),
            "TETHER_AGENT_TOKEN",
            false,
        )
        .unwrap();
        assert_eq!(resolved_env, "token-desde-env");

        // Empty file returns error without leaking any secret.
        let empty_file = tmp.join("empty.token");
        std::fs::write(&empty_file, "   \n").unwrap();
        let empty_err = resolve_agent_token_from_sources(
            None,
            Some(&empty_file.to_string_lossy()),
            "TETHER_AGENT_TOKEN",
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(empty_err.contains("vacío"));
        assert!(!empty_err.contains(file_secret));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tok_file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let bad_perm = check_token_file_security(&tok_file).unwrap_err();
            assert!(bad_perm.contains("0600"));
            assert!(!bad_perm.contains(file_secret));

            std::fs::set_permissions(&tok_file, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(check_token_file_security(&tok_file).is_ok());
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
