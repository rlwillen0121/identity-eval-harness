//! Stand-in for a vendor's native CLI executable, for process-boundary tests only.
//!
//! It calls no model and opens no socket. Each run answers with the next line of
//! `script.jsonl` beside its own executable, in the stream shape the pinned `claude -p` or
//! `codex exec` adapters parse, and counts its runs in `calls` beside it. A line is either
//! the visible text to answer with or `{"stand_in": ...}`: `"hang"` prints nothing and never
//! exits, `"exit"` answers and then exits with `code`, `"tool"` reports a tool in the tool
//! list, `"reject"` reports a vendor-side rejection with zero usage, `"stream_fault"` reports
//! the Claude CLI's compiled mid-response server error and exits 1. The fixtures are written
//! from the event shapes the adapters read; none is recorded from a real CLI.
use serde_json::{Value, json};
use std::io::{Read, Write};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("boundary-stand-in 1.0.0");
        return;
    }
    // The Codex boundary's offline catalog dump and prompt render: the stand-in has neither,
    // and such a run is not a call.
    if args.get(1).map(String::as_str) == Some("debug") {
        std::process::exit(2);
    }
    let mut prompt = String::new();
    std::io::stdin().read_to_string(&mut prompt).unwrap();
    let beside = std::env::current_exe().unwrap();
    let beside = beside.parent().unwrap();
    let counter = beside.join("calls");
    let call: usize = std::fs::read_to_string(&counter)
        .ok()
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0);
    std::fs::write(&counter, (call + 1).to_string()).unwrap();
    let script = std::fs::read_to_string(beside.join("script.jsonl")).unwrap();
    let Some(line) = script.lines().nth(call) else {
        eprintln!("stand-in script has no line for call {}", call + 1);
        std::process::exit(64);
    };
    let step: Value = serde_json::from_str(line).unwrap();
    let directive = step["stand_in"].as_str();
    if directive == Some("hang") {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    let text = if directive.is_some() {
        step["text"].as_str().unwrap_or("{}").to_owned()
    } else {
        line.to_owned()
    };
    let after = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
            .unwrap_or_default()
    };
    let session = format!("stand-in-{}", call + 1);
    let events = if args.get(1).map(String::as_str) == Some("exec") {
        std::fs::write(after("-o"), &text).unwrap();
        vec![
            json!({"type":"thread.started","thread_id":session}),
            json!({"type":"item.completed","item":{"id":"m","type":"agent_message","text":text}}),
            json!({"type":"turn.completed","usage":{"input_tokens":prompt.len(),"cached_input_tokens":0,
                "output_tokens":text.len(),"reasoning_output_tokens":0}}),
        ]
    } else {
        let model = after("--model");
        let tools = if directive == Some("tool") {
            json!(["Bash"])
        } else {
            json!([])
        };
        let init = json!({"type":"system","subtype":"init","session_id":session,"tools":tools,
            "mcp_servers":[],"model":model});
        if directive == Some("stream_fault") {
            let fault =
                "API Error: Server error mid-response. The response above may be incomplete.";
            vec![
                init,
                json!({"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":fault}]},
                    "is_api_error_message":true}),
                json!({"type":"result","subtype":"success","is_error":true,"num_turns":1,"result":fault,
                    "session_id":session,"stop_reason":"stop_sequence","terminal_reason":"api_error",
                    "permission_denials":[],"usage":{"input_tokens":2,"output_tokens":2,
                        "cache_read_input_tokens":0,"cache_creation_input_tokens":0,
                        "output_tokens_details":{"thinking_tokens":0}}}),
            ]
        } else if directive == Some("reject") {
            vec![
                init,
                json!({"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,
                    "session_id":session,"result":"stand-in rejection","usage":{"input_tokens":0,"output_tokens":0}}),
            ]
        } else {
            let mut served = serde_json::Map::new();
            served.insert(
                model,
                json!({"inputTokens":prompt.len(),"outputTokens":text.len()}),
            );
            vec![
                init,
                json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}),
                json!({"type":"result","subtype":"success","is_error":false,"num_turns":1,"result":text,
                    "session_id":session,"stop_reason":"end_turn","permission_denials":[],
                    "usage":{"input_tokens":prompt.len(),"output_tokens":text.len(),
                        "cache_read_input_tokens":0,"cache_creation_input_tokens":0,
                        "output_tokens_details":{"thinking_tokens":0},
                        "server_tool_use":{"web_search_requests":0}},
                    "modelUsage":served}),
            ]
        }
    };
    let mut stdout = std::io::stdout().lock();
    for event in events {
        writeln!(stdout, "{event}").unwrap();
    }
    stdout.flush().unwrap();
    if matches!(directive, Some("exit" | "reject" | "stream_fault")) {
        std::process::exit(step["code"].as_i64().unwrap_or(1) as i32);
    }
}
