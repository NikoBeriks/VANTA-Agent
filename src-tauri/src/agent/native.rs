use super::{decode, Action};
use crate::provider::NativeCall;
use serde_json::{json, Map, Value};

struct Spec {
    name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}

const SPECS: &[Spec] = &[
    Spec {
        name: "list",
        description: "Показать файлы по относительному пути. Точка означает корень.",
        required: &["path"],
        optional: &[],
    },
    Spec {
        name: "read",
        description: "Прочитать строки файла по относительному пути.",
        required: &["path"],
        optional: &["start_line", "line_count"],
    },
    Spec {
        name: "find",
        description: "Найти файлы по имени. Укажите относительный путь или точку.",
        required: &["path", "query"],
        optional: &[],
    },
    Spec {
        name: "search",
        description: "Найти текст в локальных файлах. Укажите относительный путь или точку.",
        required: &["path", "query"],
        optional: &[],
    },
    Spec {
        name: "write",
        description: "Сохранить текст файла по относительному пути.",
        required: &["path", "text"],
        optional: &[],
    },
    Spec {
        name: "replace",
        description: "Заменить один точный фрагмент текста файла.",
        required: &["path", "old", "new"],
        optional: &[],
    },
    Spec {
        name: "move",
        description: "Переместить локальный файл без перезаписи.",
        required: &["from", "to"],
        optional: &[],
    },
    Spec {
        name: "mkdir",
        description: "Создать папку по относительному пути.",
        required: &["path"],
        optional: &[],
    },
    Spec {
        name: "trash",
        description: "Переместить файл из рабочей папки с возможностью отката.",
        required: &["path"],
        optional: &[],
    },
    Spec {
        name: "git",
        description: "Показать состояние Git, изменения, историю или ветки.",
        required: &["action"],
        optional: &[],
    },
    Spec {
        name: "git_branch",
        description: "Создать ветку Git.",
        required: &["name"],
        optional: &[],
    },
    Spec {
        name: "git_commit",
        description: "Зафиксировать явный путь в Git. Укажите путь и сообщение.",
        required: &["path", "message"],
        optional: &[],
    },
    Spec {
        name: "git_restore",
        description: "Восстановить файл Git после подтверждения.",
        required: &["path"],
        optional: &[],
    },
    Spec {
        name: "plan",
        description: "Установить статус именованного шага плана.",
        required: &["title", "status"],
        optional: &[],
    },
    Spec {
        name: "memory",
        description: "Прочитать или сохранить заметку проекта.",
        required: &["action"],
        optional: &["text"],
    },
    Spec {
        name: "skill",
        description: "Получить список навыков или прочитать навык по имени.",
        required: &["action"],
        optional: &["name"],
    },
    Spec {
        name: "check",
        description: "Запустить одну разрешённую проверку проекта.",
        required: &["name"],
        optional: &[],
    },
    Spec {
        name: "terminal",
        description: "Запустить один именованный сценарий терминала.",
        required: &["name"],
        optional: &[],
    },
    Spec {
        name: "computer",
        description: "Осмотреть выбранное окно Windows, найти элемент или подтвердить действие в нём.",
        required: &["action"],
        optional: &["target", "value", "input", "app", "query"],
    },
    Spec {
        name: "browser",
        description: "Проверить выбранный сайт в чистой сессии. Передай один массив: navigate и все зависимые действия. Для локатора передай selector или role с необязательным name. Не заполняй поля других типов действий.",
        required: &["steps"],
        optional: &[],
    },
    Spec {
        name: "mcp",
        description: "Посмотреть или вызвать разрешённый инструмент MCP.",
        required: &["action", "server"],
        optional: &["name", "arguments"],
    },
    Spec {
        name: "office",
        description: "Создать или изменить редактируемый DOCX, XLSX, PPTX либо сохранить отдельную копию PDF. Пути относительные. Для create/edit передайте content с format и данными. DOCX: paragraphs (строки), table (строки ячеек). XLSX: cells — [{address,value}] или [{address,formula}]. PPTX: slides — [{title,body}]. Edit добавляет блоки DOCX и слайды PPTX, меняет указанные ячейки XLSX. Для export_pdf укажите path исходного Office-файла и output для PDF.",
        required: &["action", "path"],
        optional: &["content", "output"],
    },
    Spec {
        name: "plugin",
        description: "Посмотреть или вызвать инструмент установленного плагина.",
        required: &["action"],
        optional: &["plugin_id", "name", "arguments"],
    },
    Spec {
        name: "final",
        description: "Завершить задачу и сообщить фактический результат.",
        required: &["text"],
        optional: &[],
    },
];

fn schema(tool: &str, field: &str) -> Value {
    match (tool, field) {
        (_, "start_line" | "line_count") => json!({"type":"integer","minimum":1}),
        ("browser", "steps") => json!({
            "type":"array","minItems":1,"maxItems":20,
            "description":"Пример: [{\"type\":\"navigate\",\"path\":\"/\"},{\"type\":\"snapshot\"},{\"type\":\"click\",\"role\":\"button\",\"name\":\"Готово\"},{\"type\":\"expect_text\",\"selector\":\"#status\",\"text\":\"Получено\"}]",
            "items":{"type":"object","required":["type"],"additionalProperties":false,
                "properties":{
                    "type":{"type":"string","enum":["navigate","snapshot","dom","click","fill","expect_text","screenshot"]},
                    "path":{"type":"string","description":"Только для navigate. Относительный путь с /."},
                    "role":{"type":"string","description":"Роль доступности вместо selector."},
                    "name":{"type":"string","description":"Необязательное точное имя при использовании role."},
                    "selector":{"type":"string","description":"CSS вместо role и name."},
                    "value":{"type":"string","description":"Только для fill."},
                    "text":{"type":"string","description":"Только для expect_text."}
                }
            }
        }),
        ("office", "action") => json!({"type":"string","enum":["create","edit","export_pdf"]}),
        ("office", "content") => json!({"type":"object","properties":{
            "format":{"type":"string","enum":["docx","xlsx","pptx"]},
            "paragraphs":{"type":"array","items":{"type":"string"}},
            "table":{"type":"array","items":{"type":"array","items":{"type":"string"}}},
            "cells":{"type":"array","items":{"type":"object","properties":{
                "address":{"type":"string"},"value":{"type":["string","number","boolean"]},"formula":{"type":"string"}
            },"required":["address"],"additionalProperties":false}},
            "slides":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"required":["title","body"],"additionalProperties":false}}
        },"required":["format"],"additionalProperties":false}),
        (_, "arguments") => json!({"type":"object"}),
        ("git", "action") => json!({"type":"string","enum":["status","diff","log","branches"]}),
        ("plan", "status") => {
            json!({"type":"string","enum":["pending","in_progress","done","failed"]})
        }
        ("memory", "action") => json!({"type":"string","enum":["read","save"]}),
        ("skill", "action") => json!({"type":"string","enum":["list","read"]}),
        ("check", "name") => {
            json!({"type":"string","enum":["python_test","cargo_test","npm_test"]})
        }
        ("terminal", "name") => {
            json!({"type":"string","enum":["python_version","node_version","rust_version","python_test","cargo_test","npm_test","cargo_build","npm_build"]})
        }
        ("computer", "action") => {
            json!({"type":"string","enum":["inspect","find","invoke","set_value","input","launch"]})
        }
        ("computer", "app") => json!({"type":"string","enum":["notepad","calculator"]}),
        ("computer", "input") => json!({"type":"object","properties":{
            "type":{"type":"string","enum":["focus","move","click","double_click","right_click","key","text","hotkey"]},
            "x":{"type":"integer"},"y":{"type":"integer"},
            "coord_space":{"type":"string","enum":["physical","image","normalized"]},
            "key":{"type":"string"},"text":{"type":"string"},
            "combo":{"type":"string","enum":["ctrl_a","ctrl_c","ctrl_v","ctrl_z","ctrl_s"]}
        },"required":["type"],"additionalProperties":false}),
        ("mcp", "action") => json!({"type":"string","enum":["list","call"]}),
        ("plugin", "action") => json!({"type":"string","enum":["list","call"]}),
        _ => json!({"type":"string"}),
    }
}

pub(super) fn definitions(enabled: impl Fn(&str) -> bool) -> Vec<Value> {
    SPECS.iter().filter(|spec| enabled(spec.name)).map(|spec| {
        let fields = spec.required.iter().chain(spec.optional).map(|field| {
            ((*field).to_owned(), schema(spec.name, field))
        }).collect::<Map<_, _>>();
        json!({"type":"function","function":{
            "name":format!("giga_{}",spec.name),
            "description":spec.description,
            "parameters":{"type":"object","properties":fields,"required":spec.required,"additionalProperties":false}
        }})
    }).collect()
}

pub(super) fn allowed(name: &str, definitions: &[Value]) -> bool {
    definitions
        .iter()
        .any(|tool| tool["function"]["name"] == name)
}

fn canonical(name: &str, arguments: &str) -> Result<Value, &'static str> {
    let mut args: Map<String, Value> =
        serde_json::from_str(arguments).map_err(|_| "Ожидается объект аргументов инструмента")?;
    if name == "giga_action" {
        return Ok(Value::Object(args));
    }
    let spec = name
        .strip_prefix("giga_")
        .and_then(|name| SPECS.iter().find(|spec| spec.name == name))
        .ok_or("Инструмент отсутствует в контракте")?;
    if !spec.required.iter().all(|field| args.contains_key(*field)) {
        return Err("Не указаны обязательные аргументы инструмента");
    }
    for (field, value) in &args {
        if !spec.required.contains(&field.as_str()) && !spec.optional.contains(&field.as_str()) {
            return Err("Недопустимый параметр инструмента");
        }
        let schema = schema(spec.name, field);
        let valid_type = match schema["type"].as_str() {
            Some("integer") => value.as_u64().is_some_and(|number| number > 0),
            Some("array") => value
                .as_array()
                .is_some_and(|values| values.iter().all(Value::is_object)),
            Some("object") => value.is_object(),
            _ => value.is_string(),
        };
        if !valid_type
            || schema["enum"]
                .as_array()
                .is_some_and(|choices| !choices.contains(value))
        {
            return Err("Аргумент инструмента не соответствует схеме");
        }
    }
    if spec.name == "final" {
        return Ok(json!({"final":args.remove("text")}));
    }
    let base = if let Some(action) = spec.name.strip_prefix("git_") {
        args.insert("action".into(), json!(action));
        "git"
    } else {
        spec.name
    };
    args.insert("tool".into(), json!(base));
    Ok(Value::Object(args))
}

pub(super) fn action(
    call: &NativeCall,
    definitions: &[Value],
) -> Result<(Action, String), &'static str> {
    if call.id.trim().is_empty() || !allowed(&call.name, definitions) {
        return Err("Модель вернула вызов инструмента вне контракта");
    }
    let canonical = canonical(&call.name, &call.arguments)?.to_string();
    decode(&canonical).map(|action| (action, canonical))
}

pub(super) fn normalize_history(messages: &mut [Value], definitions: &[Value]) {
    for pair in messages.as_chunks_mut::<2>().0 {
        let Some(call) = pair[0]["tool_calls"].get(0) else {
            continue;
        };
        let name = call["function"]["name"].as_str().unwrap_or_default();
        if allowed(name, definitions) {
            continue;
        }
        let arguments = call["function"]["arguments"].as_str().unwrap_or("{}");
        let content = canonical(name, arguments).map_or_else(
            |_| format!("Предыдущий вызов: {name}"),
            |value| value.to_string(),
        );
        pair[0] = json!({"role":"assistant","content":content});
        pair[1] = json!({"role":"user","content":pair[1]["content"]});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_only_accepts_its_required_typed_path() {
        let tools = definitions(|name| name == "list");
        assert_eq!(
            tools[0]["function"]["parameters"]["required"],
            json!(["path"])
        );
        assert_eq!(
            tools[0]["function"]["parameters"]["properties"],
            json!({"path":{"type":"string"}})
        );
        for invalid in [
            r#"{"value":"."}"#,
            r#"{"arguments":{"path":"."}}"#,
            r#"{"path":1}"#,
        ] {
            let call = NativeCall {
                id: "id".into(),
                name: "giga_list".into(),
                arguments: invalid.into(),
            };
            assert!(action(&call, &tools).is_err());
        }
        let call = NativeCall {
            id: "id".into(),
            name: "giga_list".into(),
            arguments: r#"{"path":"."}"#.into(),
        };
        let (Action::Tool(tool), _) = action(&call, &tools).unwrap() else {
            panic!("expected tool")
        };
        assert_eq!(tool.tool, "list");
        assert_eq!(tool.args["path"], ".");
    }

    #[test]
    fn legacy_tool_exchange_can_continue_without_native_functions() {
        let mut history = [
            json!({"role":"assistant","tool_calls":[{"id":"id","function":{"name":"giga_action","arguments":"{\"tool\":\"list\",\"path\":\".\"}"}}]}),
            json!({"role":"tool","tool_call_id":"id","content":"answer.txt"}),
        ];
        normalize_history(&mut history, &[]);
        assert_eq!(history[0]["content"], r#"{"path":".","tool":"list"}"#);
        assert_eq!(history[1], json!({"role":"user","content":"answer.txt"}));
    }
}
