//! 通用 MCP stdio 服务骨架（JSON-RPC 2.0，按行通信）。
//! 各插件只提供工具定义与处理函数，不关心协议细节。

use serde_json::{json, Value};
use std::fmt;
use std::io::{self, BufRead, Write};

pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Debug, Clone)]
pub struct ToolError {
    pub message: String,
}

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ToolError {}

pub type ToolHandler = fn(Value) -> Result<Value, ToolError>;

#[derive(Clone)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub handler: ToolHandler,
}

pub struct ServerInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub instructions: &'static str,
}

fn tool_json(tool: &Tool) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
        "annotations": { "readOnlyHint": true },
    })
}

fn write_response(out: &mut impl Write, message: &Value) -> Result<(), io::Error> {
    serde_json::to_writer(&mut *out, message)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn send_result_stdout(message: &Value) {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    if let Err(error) = write_response(&mut lock, message) {
        if error.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("[zcode-session-context] 写入 stdout 失败：{error}");
        std::process::exit(1);
    }
}

fn log_protocol_error(context: &str, detail: &str) {
    eprintln!("[zcode-session-context] {context}：{detail}");
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() }
    })
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn handle_request(request: Value, tools: &[Tool], server: &ServerInfo) -> Option<Value> {
    let Some(obj) = request.as_object() else {
        return Some(jsonrpc_error(Value::Null, -32600, "Invalid Request"));
    };
    let raw_id = obj.get("id").cloned().unwrap_or(Value::Null);
    let is_notification = match obj.get("id") {
        None => true,
        Some(Value::Null) => true,
        _ => false,
    };
    // 先校验 method 再校验 id，与旧 Node 实现的错误优先级保持一致。
    let method = match obj.get("method").and_then(Value::as_str) {
        Some(method) if !method.is_empty() => method,
        _ => return Some(jsonrpc_error(raw_id, -32600, "Invalid Request: method must be a string")),
    };
    let id_valid = match obj.get("id") {
        None | Some(Value::Null) => true,
        Some(Value::String(_)) | Some(Value::Number(_)) => true,
        _ => false,
    };
    if !id_valid {
        return Some(jsonrpc_error(
            Value::Null,
            -32600,
            "Invalid Request: id must be a string, number, or null",
        ));
    }

    match method {
        "initialize" => {
            if is_notification {
                return None;
            }
            let params = obj.get("params");
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let protocol_version = if PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                PROTOCOL_VERSIONS[0]
            };
            Some(jsonrpc_result(
                raw_id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": server.name, "version": server.version },
                    "instructions": server.instructions,
                }),
            ))
        }
        "ping" => {
            if is_notification {
                return None;
            }
            Some(jsonrpc_result(raw_id, json!({})))
        }
        "tools/list" => {
            if is_notification {
                return None;
            }
            let list: Vec<Value> = tools.iter().map(tool_json).collect();
            Some(jsonrpc_result(raw_id, json!({ "tools": list })))
        }
        "tools/call" => {
            if is_notification {
                return None;
            }
            let params = obj.get("params");
            let name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty());
            let Some(name) = name else {
                return Some(jsonrpc_error(
                    raw_id,
                    -32602,
                    "Invalid params: missing tool name (params.name)",
                ));
            };
            let Some(tool) = tools.iter().find(|tool| tool.name == name) else {
                let available: Vec<&str> = tools.iter().map(|tool| tool.name).collect();
                return Some(jsonrpc_error(
                    raw_id,
                    -32602,
                    format!("Unknown tool: {name}. Available tools: {}", available.join(", ")),
                ));
            };
            let arguments = params.and_then(|p| p.get("arguments"));
            let arguments = match arguments {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(_)) => arguments.cloned().unwrap_or_else(|| json!({})),
                Some(_) => {
                    return Some(jsonrpc_result(
                        raw_id,
                        json!({
                            "isError": true,
                            "content": [{
                                "type": "text",
                                "text": "工具参数（arguments）必须是一个 JSON 对象。"
                            }]
                        }),
                    ));
                }
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (tool.handler)(arguments)
            }));
            let result = match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    let mut result = json!({
                        "content": [{ "type": "text", "text": text }]
                    });
                    if payload.is_object() {
                        result["structuredContent"] = payload;
                    }
                    result
                }
                Ok(Err(error)) => json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": error.message }]
                }),
                Err(panic_payload) => {
                    let detail = if let Some(text) = panic_payload.downcast_ref::<&str>() {
                        (*text).to_string()
                    } else if let Some(text) = panic_payload.downcast_ref::<String>() {
                        text.clone()
                    } else {
                        "未知异常".to_string()
                    };
                    log_protocol_error(
                        &format!("工具 {name} 执行异常"),
                        &format!("panic: {detail}"),
                    );
                    json!({
                        "isError": true,
                        "content": [{
                            "type": "text",
                            "text": format!("工具 {name} 执行失败：{detail}（内部错误，请查看 MCP 服务日志）")
                        }]
                    })
                }
            };
            Some(jsonrpc_result(raw_id, result))
        }
        "notifications/initialized" | "notifications/cancelled" => None,
        other => {
            if is_notification {
                None
            } else {
                Some(jsonrpc_error(
                    raw_id,
                    -32601,
                    format!("Method not found: {other}"),
                ))
            }
        }
    }
}

/// 启动 stdio 服务主循环：逐行读取 JSON-RPC 请求并同步响应。
pub fn serve(tools: Vec<Tool>, server: ServerInfo) {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut had_read_error = false;
    loop {
        let next = match lines.next() {
            Some(Ok(line)) => line,
            Some(Err(error)) => {
                log_protocol_error("读取 stdin 失败", &error.to_string());
                had_read_error = true;
                break;
            }
            None => break,
        };
        let line = next.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                send_result_stdout(&jsonrpc_error(Value::Null, -32700, "Parse error"));
                continue;
            }
        };
        if let Some(response) = handle_request(request, &tools, &server) {
            send_result_stdout(&response);
        }
    }
    if had_read_error {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo(raw: Value) -> Result<Value, ToolError> {
        Ok(json!({ "echo": raw }))
    }

    fn failing(_raw: Value) -> Result<Value, ToolError> {
        Err(ToolError::new("参数错误"))
    }

    fn fixture() -> (Vec<Tool>, ServerInfo) {
        let tools = vec![
            Tool {
                name: "echo",
                description: "desc",
                input_schema: json!({"type": "object"}),
                handler: echo,
            },
            Tool {
                name: "fail",
                description: "desc",
                input_schema: json!({"type": "object"}),
                handler: failing,
            },
        ];
        let info = ServerInfo {
            name: "test-server",
            version: "1.0.0",
            instructions: "test",
        };
        (tools, info)
    }

    #[test]
    fn initialize_negotiates_supported_version() {
        let (tools, info) = fixture();
        let response = handle_request(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            &tools,
            &info,
        )
        .unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(response["result"]["serverInfo"]["name"], "test-server");

        let fallback = handle_request(
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "unknown"}}),
            &tools,
            &info,
        )
        .unwrap();
        assert_eq!(fallback["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_response_and_invalid_requests_are_rejected() {
        let (tools, info) = fixture();
        assert!(handle_request(json!({"jsonrpc": "2.0", "method": "ping"}), &tools, &info).is_none());
        assert!(handle_request(
            json!({"jsonrpc": "2.0", "id": 1, "method": "notifications/initialized"}),
            &tools,
            &info
        )
        .is_none());
        assert!(handle_request(json!([]), &tools, &info).is_none() == false);
        let bad_method = handle_request(json!({"jsonrpc": "2.0", "id": 3}), &tools, &info).unwrap();
        assert_eq!(bad_method["error"]["code"], -32600);
        let bad_id = handle_request(json!({"jsonrpc": "2.0", "id": {"x": 1}, "method": "ping"}), &tools, &info).unwrap();
        assert_eq!(bad_id["error"]["code"], -32600);
        assert_eq!(bad_id["id"], Value::Null);
    }

    #[test]
    fn tools_call_handles_success_tool_errors_and_unknown_tools() {
        let (tools, info) = fixture();
        let ok = handle_request(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "echo", "arguments": {"a": 1}}}),
            &tools,
            &info,
        )
        .unwrap();
        assert_eq!(ok["result"]["structuredContent"]["echo"]["a"], 1);
        assert!(ok["result"].get("isError").is_none());

        let tool_error = handle_request(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "fail", "arguments": {}}}),
            &tools,
            &info,
        )
        .unwrap();
        assert_eq!(tool_error["result"]["isError"], true);
        assert_eq!(tool_error["result"]["content"][0]["text"], "参数错误");

        let non_object = handle_request(
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "echo", "arguments": []}}),
            &tools,
            &info,
        )
        .unwrap();
        assert_eq!(non_object["result"]["isError"], true);

        let unknown = handle_request(
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "nope"}}),
            &tools,
            &info,
        )
        .unwrap();
        assert_eq!(unknown["error"]["code"], -32602);
        assert!(unknown["error"]["message"].as_str().unwrap().contains("echo, fail"));
    }
}
