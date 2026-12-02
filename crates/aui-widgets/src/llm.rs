//! Understanding requests with a language model.
//!
//! Works with any OpenAI-compatible chat API: OpenRouter, a local Ollama or LM Studio,
//! or the built-in llama.cpp server. The prompt and the JSON Schema of the answer are
//! generated from the widget manifests, so new tools need no prompt work. The answer is
//! only a proposal: it goes through the same validation as a click, and nothing runs
//! until the user presses Run.

use std::time::Duration;

use aui_core::i18n::tr;
use aui_core::manifest::Manifest;
use aui_core::tf;
use aui_core::media::MediaInfo;
use aui_core::param::ParamKind;
use aui_core::runtime::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::intent::{plan_steps, short_time, Plan, ToolRef};

/// How requests are understood. Stored in the user's preferences (the API key is kept
/// separately, in the system's credential store).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LlmMode {
    /// Built-in patterns only.
    #[default]
    Off,
    /// A small model run by ffmpeg-aui itself (llama.cpp), downloaded on request.
    Builtin { model: String },
    /// The user's own server (Ollama, LM Studio, llama.cpp, vLLM…).
    Local { base_url: String, model: String },
    /// An online service such as OpenRouter.
    Online { base_url: String, model: String },
}

impl LlmMode {
    pub fn label(&self) -> String {
        match self {
            LlmMode::Off => tr("Patterns only"),
            LlmMode::Builtin { model } => tf!("Built-in · {1}", model),
            LlmMode::Local { model, .. } => tf!("Local · {1}", model),
            LlmMode::Online { base_url, model } => {
                let host = base_url.split('/').nth(2).unwrap_or(base_url);
                format!("{} · {model}", if host.contains("openrouter") { "OpenRouter" } else { host })
            }
        }
    }
}

/// Where to send the request.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
}

/// What the model decided.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Open a tool (or a chain of tools) with these settings.
    Open(Plan),
    /// Change settings of the open tool (parameter id → value).
    Update(Map<String, Value>),
    /// Run the open tool.
    Run,
    /// Only reply (question, or something the tools can't do).
    Chat,
}

#[derive(Debug, Clone)]
pub struct Answer {
    pub decision: Decision,
    pub message: String,
}

fn param_line(p: &aui_core::param::ParamSpec) -> String {
    let kind = match &p.kind {
        ParamKind::Time => "seconds".to_string(),
        ParamKind::Bool => "true/false".to_string(),
        ParamKind::Integer { min, max } => format!("integer{}", range(min.map(|v| v as f64), max.map(|v| v as f64))),
        ParamKind::Number { min, max, unit } => {
            format!("number{}{}", range(*min, *max), unit.as_ref().map(|u| format!(" {u}")).unwrap_or_default())
        }
        ParamKind::Choice { options } => {
            format!("one of {}", options.iter().map(|o| format!("\"{}\" ({})", o.value, o.label)).collect::<Vec<_>>().join(", "))
        }
        _ => "text".to_string(),
    };
    let default = if p.default.is_null() { String::new() } else { format!(", default {}", p.default) };
    format!("    - {}: {} — {}{}", p.id, kind, p.label, default)
}

fn range(min: Option<f64>, max: Option<f64>) -> String {
    match (min, max) {
        (Some(a), Some(b)) => format!(" {a}–{b}"),
        (Some(a), None) => format!(" ≥ {a}"),
        (None, Some(b)) => format!(" ≤ {b}"),
        _ => String::new(),
    }
}

/// The system prompt: what the app can do, generated from the widgets.
pub fn system_prompt(widgets: &[Manifest]) -> String {
    let mut s = String::from(
        "You are the request understanding of ffmpeg-aui, a desktop app that edits audio and video with FFmpeg.\n\
         Turn the user's request into JSON. Use only these tools and parameters:\n\n",
    );
    for m in widgets {
        s.push_str(&format!("- {} — {}. {}\n", m.id, m.name, m.description));
        for p in m.params.iter().filter(|p| p.id != "input" && p.id != "output") {
            s.push_str(&param_line(p));
            s.push('\n');
        }
    }
    s.push_str(
        "\nAnswer with JSON only:\n\
         {\"action\": \"open\" | \"update\" | \"run\" | \"chat\",\n\
          \"steps\": [{\"widget\": \"<tool id>\", \"values\": {\"<param>\": <value>}}],\n\
          \"values\": {\"<param id of the open tool>\": <value>},\n\
          \"message\": \"<one short, friendly sentence for the user>\"}\n\n\
         Rules:\n\
         - \"open\": pick one tool, or several steps in order for a combined job (e.g. cut, then compress).\n\
         - \"update\": a tool is already open and the user changes it; put the changes in \"values\" using the\n\
           parameter ids shown for the open tool.\n\
         - \"run\": the user wants to start the open tool.\n\
         - \"chat\": a question, or something these tools can't do; explain briefly in \"message\".\n\
         - Times are numbers of seconds (1:25 → 85). Only set parameters the user asked for.\n\
         - Never invent tools or parameters.\n",
    );
    s
}

/// The user turn: files, the open tool and the request.
pub fn user_prompt(files: &[MediaInfo], open: Option<(&Manifest, &State)>, request: &str) -> String {
    let mut s = String::new();
    if files.is_empty() {
        s.push_str("Files: none yet.\n");
    }
    for f in files {
        let name = std::path::Path::new(&f.path).file_name().and_then(|n| n.to_str()).unwrap_or(&f.path);
        let mut parts = vec![name.to_string()];
        parts.extend(f.duration.map(|d| format!("{} long", short_time(d))));
        if let Some(v) = f.main_video() {
            parts.extend(v.width.zip(v.height).map(|(w, h)| format!("{w}x{h}")));
            parts.extend(v.codec.clone());
        }
        if let Some(a) = f.main_audio() {
            parts.extend(a.codec.as_ref().map(|c| format!("audio {c}")));
        }
        parts.extend(f.size.map(|b| format!("{:.1} MB", b as f64 / 1e6)));
        s.push_str(&format!("File: {}\n", parts.join(", ")));
    }
    if let Some((m, state)) = open {
        let values: Map<String, Value> =
            state.iter().filter(|(k, v)| *k != "input" && *k != "output" && !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
        s.push_str(&format!("Open tool: {} ({}). Current values: {}\n", m.name, m.id, Value::Object(values)));
        let ids: Vec<&str> = m.params.iter().map(|p| p.id.as_str()).filter(|id| *id != "input" && *id != "output").collect();
        s.push_str(&format!("Parameter ids of the open tool: {}\n", ids.join(", ")));
    } else {
        s.push_str("Open tool: none.\n");
    }
    s.push_str(&format!("Request: {request}"));
    s
}

/// JSON Schema of the answer (llama.cpp turns it into a grammar, so output is always valid).
pub fn answer_schema(widget_ids: &[String]) -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["open", "update", "run", "chat"] },
            "steps": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "widget": { "type": "string", "enum": widget_ids },
                        "values": { "type": "object" }
                    },
                    "required": ["widget", "values"]
                }
            },
            "values": { "type": "object" },
            "message": { "type": "string" }
        },
        "required": ["action", "message"]
    })
}

fn first_json_object(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(&text[start..=end]).ok()
}

/// Turns the model's JSON into a decision, dropping unknown tools and parameters.
pub fn interpret(v: &Value, widgets: &[Manifest]) -> Answer {
    let message = v["message"].as_str().unwrap_or_default().trim().to_string();
    let known = |id: &str| widgets.iter().find(|m| m.id == id);
    let decision = match v["action"].as_str().unwrap_or("chat") {
        "open" => {
            let steps: Vec<(String, Map<String, Value>)> = v["steps"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| {
                            let m = known(s["widget"].as_str()?)?;
                            let values: Map<String, Value> = s["values"]
                                .as_object()
                                .map(|o| o.iter().filter(|(k, _)| m.param(k).is_some()).map(|(k, v)| (k.clone(), v.clone())).collect())
                                .unwrap_or_default();
                            Some((m.id.clone(), values))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if steps.is_empty() {
                Decision::Chat
            } else {
                let prefixes = ["step1", "step2", "step3", "step4", "step5"];
                let named: Vec<(&str, &str, Map<String, Value>)> = steps
                    .iter()
                    .enumerate()
                    .map(|(i, (w, vals))| (prefixes.get(i).copied().unwrap_or("step"), w.as_str(), vals.clone()))
                    .collect();
                Decision::Open(plan_steps(named))
            }
        }
        "update" => Decision::Update(v["values"].as_object().cloned().unwrap_or_default()),
        "run" => Decision::Run,
        _ => Decision::Chat,
    };
    Answer { decision, message }
}

fn post(endpoint: &Endpoint, body: &Value) -> Result<Value, (u16, String)> {
    let url = format!("{}/chat/completions", endpoint.base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(90)).build();
    let mut req = agent.post(&url).set("Content-Type", "application/json").set("X-Title", "ffmpeg-aui");
    if let Some(key) = endpoint.api_key.as_deref().filter(|k| !k.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {key}"));
    }
    match req.send_json(body.clone()) {
        Ok(r) => r.into_json::<Value>().map_err(|e| (0, e.to_string())),
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or(text);
            Err((code, msg))
        }
        Err(e) => Err((0, e.to_string())),
    }
}

/// Function name for a widget id (`media.video.cutter` → `media_video_cutter`).
fn function_name(id: &str) -> String {
    id.replace('.', "_")
}

/// One function per tool, with its parameters as JSON Schema (OpenAI `tools` format),
/// plus `run_open_tool`. This is the format small function-calling models are trained on.
pub fn tool_functions(widgets: &[Manifest]) -> Vec<Value> {
    let mut tools: Vec<Value> = widgets
        .iter()
        .map(|m| {
            let props: Map<String, Value> = m
                .params
                .iter()
                .filter(|p| p.id != "input" && p.id != "output")
                .map(|p| {
                    let mut s = p.json_schema();
                    if matches!(p.kind, ParamKind::Time) {
                        s["type"] = json!("number");
                        s["description"] = json!(format!("{} (seconds)", p.label));
                    }
                    (p.id.clone(), s)
                })
                .collect();
            json!({
                "type": "function",
                "function": {
                    "name": function_name(&m.id),
                    "description": format!("{}: {}", m.name, m.description),
                    "parameters": { "type": "object", "properties": props }
                }
            })
        })
        .collect();
    tools.push(json!({
        "type": "function",
        "function": {
            "name": "run_open_tool",
            "description": "Start the tool that is open now (the user says run, go, start, do it).",
            "parameters": { "type": "object", "properties": {} }
        }
    }));
    tools
}

fn tools_system_prompt() -> String {
    "You control ffmpeg-aui, a desktop app that edits audio and video. Call the functions that do what the user \
     asks. For a combined job call several functions in order (for example cut, then compress). Times are numbers \
     of seconds (1:25 is 85). Only pass the parameters the user asked for. If a tool is open and the user changes \
     it, call that tool's function with only the changed values. Call run_open_tool to start the open tool. \
     If no function fits, answer in one short sentence."
        .to_string()
}

/// Parses Gemma's native call text, `<start_function_call>call:name{key:<escape>text<escape>,n:3}<end_function_call>`,
/// into OpenAI-style calls. Small models tend to keep listing calls after the right
/// ones, so this stops at the first repeated function or after `run_open_tool`.
pub fn parse_gemma_calls(text: &str) -> Vec<Value> {
    let mut calls = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for chunk in text.split("call:").skip(1) {
        let Some(open) = chunk.find('{') else { continue };
        let name = chunk[..open].trim().to_string();
        if name.is_empty() || !seen.insert(name.clone()) {
            break;
        }
        let body = &chunk[open + 1..];
        let mut args = Map::new();
        let mut rest = body;
        loop {
            rest = rest.trim_start_matches([',', ' ']);
            if rest.is_empty() || rest.starts_with('}') {
                break;
            }
            let Some(colon) = rest.find(':') else { break };
            let key = rest[..colon].trim().to_string();
            rest = &rest[colon + 1..];
            let value = if let Some(r) = rest.strip_prefix("<escape>") {
                let end = r.find("<escape>").unwrap_or(r.len());
                let v = Value::String(r[..end].to_string());
                rest = r.get(end + 8..).unwrap_or("");
                v
            } else {
                let end = rest.find([',', '}']).unwrap_or(rest.len());
                let raw = rest[..end].trim();
                rest = &rest[end..];
                serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
            };
            args.insert(key, value);
        }
        calls.push(json!({ "function": { "name": name, "arguments": Value::Object(args) } }));
        // Untrained Gemma models list one call after another (rotate, compress, mute…)
        // after the one that was asked for; only the first is meaningful.
        break;
    }
    calls
}

/// Turns OpenAI `tool_calls` into a decision.
pub fn interpret_tool_calls(calls: &[Value], message: &str, widgets: &[Manifest]) -> Answer {
    let mut steps: Vec<(String, Map<String, Value>)> = Vec::new();
    let mut run = false;
    for call in calls {
        let name = call["function"]["name"].as_str().unwrap_or_default();
        let args: Value = match &call["function"]["arguments"] {
            Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
            other => other.clone(),
        };
        if name == "run_open_tool" {
            run = true;
            continue;
        }
        if let Some(m) = widgets.iter().find(|m| function_name(&m.id) == name) {
            let values: Map<String, Value> = args
                .as_object()
                .map(|o| o.iter().filter(|(k, v)| m.param(k).is_some() && !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            steps.push((m.id.clone(), values));
        }
    }
    let decision = if !steps.is_empty() {
        let prefixes = ["step1", "step2", "step3", "step4", "step5"];
        let named: Vec<(&str, &str, Map<String, Value>)> = steps
            .iter()
            .enumerate()
            .map(|(i, (w, v))| (prefixes.get(i).copied().unwrap_or("step"), w.as_str(), v.clone()))
            .collect();
        Decision::Open(plan_steps(named))
    } else if run {
        Decision::Run
    } else {
        Decision::Chat
    };
    Answer { decision, message: message.trim().to_string() }
}

/// Sends the request and returns the model's decision. Uses function calling, and falls
/// back to a JSON answer for servers or models without tool support.
pub fn ask(endpoint: &Endpoint, widgets: &[Manifest], files: &[MediaInfo], open: Option<(&Manifest, &State)>, request: &str) -> Result<Answer, String> {
    let body = json!({
        "model": endpoint.model,
        "messages": [
            { "role": "system", "content": tools_system_prompt() },
            { "role": "user", "content": user_prompt(files, open, request) }
        ],
        "tools": tool_functions(widgets),
        "tool_choice": "auto",
        "temperature": 0.1,
        "max_tokens": 220
    });
    match post(endpoint, &body) {
        Ok(reply) => {
            if std::env::var_os("AUI_LLM_DEBUG").is_some() {
                eprintln!("LLM raw reply: {}", reply["choices"][0]["message"]);
            }
            let msg = &reply["choices"][0]["message"];
            let content = msg["content"].as_str().unwrap_or_default();
            if let Some(calls) = msg["tool_calls"].as_array().filter(|c| !c.is_empty()) {
                return Ok(interpret_tool_calls(calls, content, widgets));
            }
            if content.contains("call:") {
                let calls = parse_gemma_calls(content);
                if !calls.is_empty() {
                    return Ok(interpret_tool_calls(&calls, "", widgets));
                }
            }
            // Some models put the call (or our JSON shape) in the text.
            if let Some(v) = first_json_object(content) {
                if v.get("action").is_some() {
                    return Ok(interpret(&v, widgets));
                }
            }
            if !content.trim().is_empty() && !content.contains("<start_function_call>") {
                return Ok(Answer { decision: Decision::Chat, message: content.trim().to_string() });
            }
            ask_json(endpoint, widgets, files, open, request)
        }
        Err((400 | 422, _)) => ask_json(endpoint, widgets, files, open, request),
        Err(e) => Err(describe(e)),
    }
}

/// The JSON-answer variant (schema-constrained where the server supports it).
fn ask_json(endpoint: &Endpoint, widgets: &[Manifest], files: &[MediaInfo], open: Option<(&Manifest, &State)>, request: &str) -> Result<Answer, String> {
    let ids: Vec<String> = widgets.iter().map(|m| m.id.clone()).collect();
    let messages = json!([
        { "role": "system", "content": system_prompt(widgets) },
        { "role": "user", "content": user_prompt(files, open, request) }
    ]);
    let mut body = json!({
        "model": endpoint.model,
        "messages": messages,
        "temperature": 0.1,
        "max_tokens": 400,
        "response_format": {
            "type": "json_schema",
            "json_schema": { "name": "ffmpeg_aui_answer", "schema": answer_schema(&ids) }
        }
    });
    let reply = match post(endpoint, &body) {
        Ok(v) => v,
        // Some servers don't support structured output: ask again for plain JSON.
        Err((400 | 422, _)) => {
            body.as_object_mut().expect("object").remove("response_format");
            post(endpoint, &body).map_err(describe)?
        }
        Err(e) => return Err(describe(e)),
    };
    let content = reply["choices"][0]["message"]["content"].as_str().unwrap_or_default();
    let v = first_json_object(content).ok_or_else(|| tr("the model didn't answer with JSON"))?;
    Ok(interpret(&v, widgets))
}

fn describe((code, msg): (u16, String)) -> String {
    match code {
        401 | 403 => tf!("the API key was refused ({1})", msg),
        404 => tf!("the model or address wasn't found ({1})", msg),
        429 => tr("too many requests or no credit left; try again later"),
        0 => tf!("couldn't reach the model ({1})", msg),
        _ => tf!("the model returned an error {1}: {2}", code, msg),
    }
}

/// A tiny request to check address, key and model.
pub fn test(endpoint: &Endpoint) -> Result<String, String> {
    let body = json!({
        "model": endpoint.model,
        "messages": [{ "role": "user", "content": "Reply with the single word: ready" }],
        "max_tokens": 5,
        "temperature": 0
    });
    let v = post(endpoint, &body).map_err(describe)?;
    Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("ok").trim().to_string())
}

/// The plan's tool, if it is a single widget.
pub fn single_widget(plan: &Plan) -> Option<&str> {
    match &plan.tool {
        ToolRef::Widget { id } => Some(id),
        ToolRef::Composite { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compressor::Compressor;
    use crate::cutter::VideoCutter;
    use aui_core::runtime::WidgetLogic;

    fn widgets() -> Vec<Manifest> {
        vec![VideoCutter::new().manifest().clone(), Compressor::new().manifest().clone()]
    }

    #[test]
    fn prompt_lists_tools_and_params() {
        let p = system_prompt(&widgets());
        assert!(p.contains("media.video.cutter"));
        assert!(p.contains("- start: seconds"));
        assert!(p.contains("\"720\" (720p)"));
        assert!(!p.contains("- input:"));
    }

    #[test]
    fn interprets_a_combined_open() {
        let v = json!({
            "action": "open",
            "steps": [
                {"widget": "media.video.cutter", "values": {"start": 15, "end": 85, "bogus": 1}},
                {"widget": "media.video.compressor", "values": {"resolution": "720"}},
                {"widget": "made.up.tool", "values": {}}
            ],
            "message": "Cutting and shrinking it."
        });
        let a = interpret(&v, &widgets());
        let Decision::Open(plan) = a.decision else { panic!("expected open") };
        assert_eq!(plan.values["step1.start"], json!(15));
        assert!(!plan.values.contains_key("step1.bogus"));
        assert_eq!(plan.values["step2.resolution"], json!("720"));
        assert_eq!(a.message, "Cutting and shrinking it.");
    }

    #[test]
    fn interprets_tool_calls() {
        let calls = vec![
            json!({"function": {"name": "media_video_cutter", "arguments": "{\"start\": 15, \"end\": 85}"}}),
            json!({"function": {"name": "media_video_compressor", "arguments": {"resolution": "720"}}}),
        ];
        let a = interpret_tool_calls(&calls, "", &widgets());
        let Decision::Open(plan) = a.decision else { panic!("expected open") };
        assert_eq!(plan.values["step1.end"], json!(85));
        assert_eq!(plan.values["step2.resolution"], json!("720"));
        let run = interpret_tool_calls(&[json!({"function": {"name": "run_open_tool", "arguments": "{}"}})], "", &widgets());
        assert_eq!(run.decision, Decision::Run);
        let tools = tool_functions(&widgets());
        assert_eq!(tools[0]["function"]["name"], "media_video_cutter");
        assert_eq!(tools[0]["function"]["parameters"]["properties"]["start"]["type"], "number");
    }

    #[test]
    fn parses_gemma_native_calls_and_stops_rambling() {
        let text = "<start_function_call>call:media_audio_extractor{format:<escape>mp3<escape>}<end_function_call>\
                    call:media_video_compressor{crf:16}<end_function_call>call:media_audio_extractor{format:<escape>wav<escape>}";
        let calls = parse_gemma_calls(text);
        assert_eq!(calls.len(), 1, "rambling calls after the first are dropped");
        assert_eq!(calls[0]["function"]["arguments"]["format"], "mp3");
    }

    #[test]
    fn reads_json_wrapped_in_text() {
        let v = first_json_object("Sure! ```json\n{\"action\":\"run\",\"message\":\"Go\"}\n```").unwrap();
        assert_eq!(interpret(&v, &widgets()).decision, Decision::Run);
    }
}
