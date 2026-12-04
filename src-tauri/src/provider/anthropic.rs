use super::{json, NativeCall, Options, Reply, Value};

pub(super) const BASE: &str = "https://api.anthropic.com/v1";
pub(super) const VERSION: &str = "2023-06-01";

pub(super) fn body(
    model: &str,
    messages: &[Value],
    tools: &[Value],
    options: &Options,
) -> Result<Value, String> {
    let mut system = Vec::new();
    let mut turns = Vec::new();
    for message in messages {
        let role = message["role"]
            .as_str()
            .ok_or("Некорректная роль сообщения")?;
        if role == "system" {
            system.push(
                message["content"]
                    .as_str()
                    .ok_or("Некорректная системная инструкция")?,
            );
            continue;
        }
        let mut blocks = Vec::new();
        let content = &message["content"];
        match role {
            "tool" => blocks.push(json!({
                "type":"tool_result", "tool_use_id":message["tool_call_id"],
                "content":content.as_str().ok_or("Некорректный результат инструмента")?,
            })),
            "user" | "assistant" => {
                if let Some(text) = content.as_str().filter(|value| !value.is_empty()) {
                    blocks.push(json!({"type":"text", "text":text}));
                }
                if let Some(parts) = content.as_array() {
                    for part in parts {
                        match part["type"].as_str() {
                            Some("text") => blocks.push(json!({"type":"text","text":part["text"]})),
                            Some("image_url") => {
                                let (mime, data) = part
                                    .pointer("/image_url/url")
                                    .and_then(Value::as_str)
                                    .and_then(|url| url.strip_prefix("data:"))
                                    .and_then(|value| value.split_once(";base64,"))
                                    .filter(|(mime, _)| matches!(*mime, "image/png" | "image/jpeg"))
                                    .ok_or("Claude принимает вложенные PNG и JPEG")?;
                                blocks.push(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}));
                            }
                            _ => return Err("Неизвестный тип блока сообщения".into()),
                        }
                    }
                }
                if let Some(calls) = message["tool_calls"].as_array() {
                    for call in calls {
                        let arguments = call
                            .pointer("/function/arguments")
                            .and_then(Value::as_str)
                            .ok_or("Нет аргументов вызова инструмента")?;
                        let input: Value = serde_json::from_str(arguments)
                            .map_err(|_| "Некорректные аргументы вызова инструмента")?;
                        blocks.push(json!({"type":"tool_use","id":call["id"],"name":call["function"]["name"],"input":input}));
                    }
                }
            }
            _ => return Err("Роль сообщения не поддерживается Claude".into()),
        }
        if !blocks.is_empty() {
            turns
                .push(json!({"role":if role == "tool" { "user" } else { role }, "content":blocks}));
        }
    }
    if turns.is_empty() {
        return Err("Claude ожидает сообщение пользователя".into());
    }
    let mut body = json!({
        "model": model, "messages": turns, "stream": options.streaming,
        "max_tokens": options.max_tokens.unwrap_or(4096),
    });
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if let Some(temperature) = options.temperature {
        if temperature > 1.0 {
            return Err("Temperature для Claude должна быть от 0 до 1".into());
        }
        body["temperature"] = json!(temperature);
    } else if let Some(top_p) = options.top_p {
        body["top_p"] = json!(top_p);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools.iter().map(|tool| {
            let function = &tool["function"];
            json!({"name":function["name"],"description":function["description"],"input_schema":function["parameters"]})
        }).collect::<Vec<_>>());
        body["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":true});
    }
    Ok(body)
}

#[derive(Default)]
pub(super) struct StreamState {
    input: Option<u64>,
    output: Option<u64>,
    tool_block: Option<u64>,
}

impl StreamState {
    pub(super) fn event(
        &mut self,
        value: &Value,
        reply: &mut Reply,
        emit: &mut (dyn FnMut(String) + Send),
    ) -> Result<bool, String> {
        match value["type"].as_str() {
            Some("message_start") => self.update_usage(&value["message"]["usage"], reply),
            Some("message_delta") => {
                validate_finish(&value["delta"]["stop_reason"])?;
                self.update_usage(&value["usage"], reply);
            }
            Some("content_block_start") => {
                let block = &value["content_block"];
                apply_block(block, reply, emit)?;
                if block["type"] == "tool_use" {
                    self.tool_block = value["index"].as_u64();
                    if block["input"]
                        .as_object()
                        .is_some_and(|input| input.is_empty())
                    {
                        if let Some(call) = &mut reply.native_call {
                            call.arguments.clear();
                        }
                    }
                }
            }
            Some("content_block_delta") => {
                let delta = &value["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => append_text(&delta["text"], reply, emit),
                    Some("input_json_delta") if self.tool_block == value["index"].as_u64() => {
                        let arguments = reply
                            .native_call
                            .as_mut()
                            .ok_or("Не получено начало вызова инструмента")?;
                        let part = delta["partial_json"]
                            .as_str()
                            .ok_or("Некорректные аргументы инструмента Claude")?;
                        if arguments.arguments.len() + part.len() > 48_000 {
                            return Err("Вызов инструмента модели слишком велик".into());
                        }
                        arguments.arguments.push_str(part);
                    }
                    _ => {}
                }
            }
            Some("message_stop") => {
                if let Some(call) = &mut reply.native_call {
                    if call.arguments.is_empty() {
                        call.arguments = "{}".into();
                    }
                }
                return Ok(true);
            }
            Some("error") => return Err("Claude сообщил об ошибке генерации".into()),
            _ => {}
        }
        Ok(false)
    }

    fn update_usage(&mut self, usage: &Value, reply: &mut Reply) {
        if let Some(input) = usage["input_tokens"].as_u64() {
            self.input = Some(
                input
                    .saturating_add(
                        usage["cache_creation_input_tokens"]
                            .as_u64()
                            .unwrap_or_default(),
                    )
                    .saturating_add(
                        usage["cache_read_input_tokens"]
                            .as_u64()
                            .unwrap_or_default(),
                    ),
            );
        }
        if let Some(output) = usage["output_tokens"].as_u64() {
            self.output = Some(output);
        }
        reply.tokens = self
            .input
            .zip(self.output)
            .map(|(input, output)| input.saturating_add(output));
    }
}

pub(super) fn reply(value: &Value, emit: &mut (dyn FnMut(String) + Send)) -> Result<Reply, String> {
    validate_finish(&value["stop_reason"])?;
    let mut reply = Reply::default();
    let content = value["content"]
        .as_array()
        .ok_or("Claude вернул неизвестный формат сообщения")?;
    for block in content {
        apply_block(block, &mut reply, emit)?;
    }
    StreamState::default().update_usage(&value["usage"], &mut reply);
    Ok(reply)
}

fn validate_finish(reason: &Value) -> Result<(), String> {
    if matches!(
        reason.as_str(),
        Some("max_tokens" | "model_context_window_exceeded" | "refusal")
    ) {
        return Err("Модель остановила генерацию до полного ответа".into());
    }
    Ok(())
}

fn append_text(text: &Value, reply: &mut Reply, emit: &mut (dyn FnMut(String) + Send)) {
    if let Some(text) = text.as_str().filter(|text| !text.is_empty()) {
        reply.text.push_str(text);
        emit(text.into());
    }
}

fn apply_block(
    block: &Value,
    reply: &mut Reply,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<(), String> {
    match block["type"].as_str() {
        Some("text") => append_text(&block["text"], reply, emit),
        Some("tool_use") => {
            if reply.native_call.is_some() {
                return Err("Модель вернула несколько инструментов за шаг".into());
            }
            let id = block["id"]
                .as_str()
                .ok_or("Не указан ID вызова инструмента Claude")?;
            let name = block["name"]
                .as_str()
                .ok_or("Не указано имя инструмента Claude")?;
            let arguments = block["input"].to_string();
            if id.len() > 256 || name.len() > 128 || arguments.len() > 48_000 {
                return Err("Вызов инструмента модели слишком велик".into());
            }
            reply.native_call = Some(NativeCall {
                id: id.into(),
                name: name.into(),
                arguments,
            });
        }
        _ => {}
    }
    Ok(())
}
