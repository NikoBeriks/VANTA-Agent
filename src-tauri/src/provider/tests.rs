use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::thread;

const KEY: &str = "test-key-not-a-secret";
type FixtureReply = (&'static str, &'static str, &'static str);

#[tokio::test]
async fn gemini_discovers_chat_models_via_google_models_endpoint() {
    let (base, requests) = http_fixture(vec![
        ("200 OK", "Content-Type: application/json\r\n", r#"{"models":[{"name":"models/gemini-4-hydrogen","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-embedding-001","supportedGenerationMethods":["embedContent"]}],"nextPageToken":"cursor +"}"#),
        ("200 OK", "Content-Type: application/json\r\n", r#"{"models":[{"name":"models/gemini-3.8-flash","supportedGenerationMethods":["generateContent"]}]}"#),
    ]);
    let mut provider = Provider::new_with_base(Source::Custom, KEY.into(), None,
        Some("https://generativelanguage.googleapis.com/v1beta/openai".into())).unwrap();
    provider.client = Client::builder().no_proxy().build().unwrap();
    provider.base = format!("{base}/v1beta/openai");
    assert_eq!(provider.models().await.unwrap(), ["gemini-4-hydrogen", "gemini-3.8-flash"]);
    let first = received(&requests).to_ascii_lowercase();
    assert!(first.starts_with("get /v1beta/models?pagesize=1000 "));
    assert!(first.contains(&format!("x-goog-api-key: {KEY}")));
    assert!(!first.contains("authorization:"));
    assert!(received(&requests).contains("pageToken=cursor+%2B"));
}

#[tokio::test]
async fn gemini_compatible_stream_carries_thinking_images_and_function_arguments() {
    let events = concat!(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-one","function":{"name":"giga_list","arguments":"{\"path\":"}}]}}]}"#, "\n\n",
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\".\"}"}}]},"finish_reason":"tool_calls"}]}"#, "\n\n",
        r#"data: {"choices":[],"usage":{"total_tokens":18}}"#, "\n\n",
        "data: [DONE]\n\n",
    );
    let (base, requests) = http_fixture(vec![("200 OK", "Content-Type: text/event-stream\r\n", events)]);
    let mut provider = Provider::new_with_base(Source::Custom, KEY.into(), None, Some(gemini::BASE.into())).unwrap();
    provider.client = Client::builder().no_proxy().build().unwrap();
    provider.base = format!("{base}/v1beta/openai");
    let messages = [json!({"role":"user","content":[
        {"type":"text","text":"List the folder"},
        {"type":"image_url","image_url":{"url":"data:image/png;base64,fixture"}}
    ]})];
    let tools = [json!({"type":"function","function":{"name":"giga_list","parameters":{"type":"object"}}})];
    let options = Options { reasoning_effort: Some("low".into()), ..Options::default() };
    let reply = provider.complete_agent("gemini-4-hydrogen", &messages, &options, &tools, &mut |_| {}).await.unwrap();
    assert_eq!(reply.tokens, Some(18));
    let call = reply.native_call.unwrap();
    assert_eq!(call.name, "giga_list");
    assert_eq!(call.arguments, r#"{"path":"."}"#);
    let request = received(&requests);
    assert!(request.starts_with("POST /v1beta/openai/chat/completions HTTP/1.1"));
    assert!(request.contains(&format!("authorization: Bearer {KEY}")));
    let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["reasoning_effort"], "low");
    assert_eq!(body["messages"][0]["content"][1]["type"], "image_url");
    assert_eq!(body["tools"][0]["function"]["name"], "giga_list");
}

#[tokio::test]
async fn desktop_vision_sends_multipart_without_storing_the_input_pixels() {
    use crate::{
        agent::{self, Execution, Mode},
        store::{Run, Settings, Store},
        vision::{ImageInput, Images},
    };
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path().join("state.db")).unwrap();
    let (base, requests) = http_fixture(vec![(
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"choices":[{"message":{"content":"green"},"finish_reason":"stop"}]}"#,
    )]);
    let provider = fixture_provider(Source::Studio, base);
    let settings = Settings {
        source: Source::Studio,
        model: "GigaChat-4-708B-A41B".into(),
        options: Options {
            streaming: false,
            ..Options::default()
        },
        ..Settings::default()
    };
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 2, 1);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 128, 0, 0, 128, 0]).unwrap();
        writer.finish().unwrap();
    }
    let images = Images::prepare(vec![ImageInput {
        data_url: format!("data:image/png;base64,{}", STANDARD.encode(png)),
        monitor: None,
        region: None,
    }])
    .unwrap();
    let execution = Execution {
        images,
        ..Execution::current_process(false).unwrap()
    };
    let run = Run::new("What color is shown?".into(), Mode::Chat, String::new());
    let run = agent::execute(
        &store,
        run,
        &settings,
        provider,
        execution,
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(run.status, "done");
    assert_eq!(run.answer, "green");
    let request = received(&requests);
    let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    let content = &body["messages"][1]["content"];
    assert_eq!(content[0]["text"], "What color is shown?");
    assert_eq!(content[1]["type"], "image_url");
    let url = content[1]["image_url"]["url"].as_str().unwrap();
    assert!(url.starts_with("data:image/png;base64,"));
    let saved = serde_json::to_string(&store.get_run(&run.id).unwrap()).unwrap();
    assert!(!saved.contains(url));
    assert!(!saved.contains("image_url"));
    assert!(completion_body(
        &settings.model,
        body["messages"].as_array().unwrap(),
        Source::Custom,
        &settings.options,
        CustomCapabilities::default(),
    )
    .is_err());
}

#[tokio::test]
async fn malformed_native_calls_switch_once_to_text_without_executing_them() {
    use crate::{
        agent::{self, Execution, Mode},
        store::{Run, Settings, Store},
    };
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let store = Store::open(temp.path().join("state.db")).unwrap();
    let response_header = "Content-Type: application/json\r\n";
    let (base, requests) = http_fixture(vec![
        (
            "200 OK",
            response_header,
            r#"{"choices":[{"message":{"tool_calls":[{"id":"call-1","type":"function","function":{"name":"giga_list","arguments":"{\"value\":\".\"}"}}]}}]}"#,
        ),
        (
            "200 OK",
            response_header,
            r#"{"choices":[{"message":{"tool_calls":[{"id":"call-2","type":"function","function":{"name":"giga_write","arguments":"{\"value\":\"bad.txt\",\"text\":\"should not be written\"}"}}]}}]}"#,
        ),
        (
            "200 OK",
            response_header,
            r#"{"choices":[{"message":{"content":"{\"tool\":\"write\",\"path\":\"good.txt\",\"text\":\"written in text mode\"}"}}]}"#,
        ),
        (
            "200 OK",
            response_header,
            r#"{"choices":[{"message":{"content":"{\"final\":\"Готово\"}"}}]}"#,
        ),
    ]);
    let provider = fixture_provider(Source::Studio, base);
    let settings = Settings {
        source: Source::Studio,
        model: "GigaChat-4-708B-A41B".into(),
        workspace: workspace.display().to_string(),
        options: Options {
            streaming: false,
            ..Options::default()
        },
        ..Settings::default()
    };
    let mut run = Run::new(
        "Запиши тестовый файл".into(),
        Mode::Agent,
        settings.workspace.clone(),
    );
    run.max_steps = 3;
    let paused = agent::execute(
        &store,
        run,
        &settings,
        provider.clone(),
        Execution::current_process(false).unwrap(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(paused.status, "paused", "{:?}", paused.events);
    let finished = agent::execute(
        &store,
        store.get_run(&paused.id).unwrap(),
        &settings,
        provider,
        Execution::current_process(false).unwrap(),
        CancellationToken::new(),
        &mut |_| {},
    )
    .await;
    assert_eq!(finished.status, "done", "{:?}", finished.events);
    assert_eq!(finished.steps_used, 4);
    assert!(!workspace.join("bad.txt").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join("good.txt")).unwrap(),
        "written in text mode"
    );
    let read_body = || {
        let request = received(&requests);
        serde_json::from_str::<Value>(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let first = read_body();
    let native_prompt = first["messages"][0]["content"].as_str().unwrap();
    assert!(!native_prompt.contains(r#"{"tool":"write""#));
    assert!(native_prompt.contains("giga_final"));
    let list_tool = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "giga_list")
        .unwrap();
    assert_eq!(
        list_tool["function"]["parameters"]["properties"],
        json!({"path":{"type":"string"}})
    );
    assert_eq!(
        list_tool["function"]["parameters"]["required"],
        json!(["path"])
    );
    assert!(read_body()["tools"].is_array());
    let third = read_body();
    assert!(third.get("tools").is_none());
    let text_prompt = third["messages"][0]["content"].as_str().unwrap();
    assert!(text_prompt.contains(r#"{"final""#));
    assert!(!text_prompt.contains("giga_final"));
    assert!(!text_prompt.contains("cargo_build"));
    assert!(third["messages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|message| message.get("tool_calls").is_none()));
    let resumed = read_body();
    assert!(resumed.get("tools").is_none());
    assert!(resumed["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("good.txt"));
}

#[cfg(windows)]
#[tokio::test]
async fn studio_explicit_key_is_used_and_records_reported_tokens() {
    let profile = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(profile.path().join("profile.db")).unwrap();
    let models = ["GigaChat-4-708B-A41B".to_owned()];
    store.add_studio_key("Main", KEY, &models).unwrap();
    let backup = store
        .add_studio_key("Worker", "test-backup", &models)
        .unwrap();
    let (base, requests) = http_fixture(vec![(
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"choices":[{"message":{"content":"готово"}}],"usage":{"total_tokens":47}}"#,
    )]);
    let mut provider = fixture_provider(Source::Studio, base);
    provider.studio = Some(
        store
            .studio_access(Some(&backup), Some(&models[0]))
            .unwrap(),
    );
    let reply = provider
        .complete(
            &models[0],
            &[json!({"role":"user","content":"test"})],
            &Options {
                streaming: false,
                ..Options::default()
            },
            &mut |_| {},
        )
        .await
        .unwrap();
    assert_eq!(reply.tokens, Some(47));
    assert!(received(&requests).contains("authorization: Bearer test-backup\r\n"));
    let profiles = store.studio_keys().unwrap();
    assert_eq!(profiles[0].requests, 0);
    assert_eq!(profiles[1].requests, 1);
    assert_eq!(profiles[1].tokens, 47);
    assert_eq!(profiles[1].usage_reports, 1);
}

#[cfg(windows)]
#[tokio::test]
async fn studio_rate_limit_cools_down_all_keys_and_never_uses_backup() {
    let profile = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(profile.path().join("profile.db")).unwrap();
    let models = ["GigaChat-4-708B-A41B".to_owned()];
    store.add_studio_key("Main", KEY, &models).unwrap();
    store
        .add_studio_key("Reserve", "test-backup", &models)
        .unwrap();
    let (base, requests) =
        http_fixture(vec![("429 Too Many Requests", "Retry-After: 120\r\n", KEY)]);
    let mut provider = fixture_provider(Source::Studio, base);
    provider.studio = Some(store.studio_access(None, None).unwrap());
    assert!(provider.models().await.unwrap_err().contains("429"));
    assert!(received(&requests).contains("authorization: Bearer test-key-not-a-secret\r\n"));
    assert!(provider.models().await.is_err());
    let profiles = store.studio_keys().unwrap();
    assert_eq!(profiles[0].failed_requests, 1);
    assert_eq!(profiles[1].requests, 0);
    assert!(profiles
        .iter()
        .all(|profile| profile.cooldown_until.is_some()));
}

#[cfg(windows)]
#[tokio::test]
async fn studio_uses_one_reserve_after_rejected_primary_and_remembers_cooldown() {
    let profile = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(profile.path().join("profile.db")).unwrap();
    let models = ["GigaChat-4-708B-A41B".to_owned()];
    let main = store.add_studio_key("Main", KEY, &models).unwrap();
    store
        .add_studio_key("Reserve", "test-backup", &models)
        .unwrap();
    let ok = (
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"data":[{"id":"GigaChat-4-708B-A41B"}]}"#,
    );
    let (base, requests) = http_fixture(vec![("401 Unauthorized", "", KEY), ok, ok]);
    let mut provider = fixture_provider(Source::Studio, base);
    provider.studio = Some(store.studio_access(None, None).unwrap());
    assert_eq!(provider.models().await.unwrap(), models);
    assert_eq!(provider.models().await.unwrap(), models);
    assert!(received(&requests).contains("authorization: Bearer test-key-not-a-secret\r\n"));
    for _ in 0..2 {
        assert!(received(&requests).contains("authorization: Bearer test-backup\r\n"));
    }
    provider.studio = Some(store.studio_access(Some(&main), None).unwrap());
    assert!(provider.models().await.is_err());
    let profiles = store.studio_keys().unwrap();
    assert_eq!(profiles[0].failed_requests, 1);
    assert_eq!(profiles[1].requests, 2);
}

fn http_fixture(responses: Vec<FixtureReply>) -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (observed, requests) = mpsc::channel();

    thread::spawn(move || {
        for (status, headers, body) in responses {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            observed.send(read_request(&socket)).unwrap();
            write!(
                socket,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (format!("http://{address}"), requests)
}

fn read_request(socket: &TcpStream) -> String {
    let mut buffer = BufReader::new(socket);
    let mut request = String::new();
    let mut n = 0;
    loop {
        let mut line = String::new();
        buffer.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(size) = lower.strip_prefix("content-length:") {
            n = size.trim().parse().unwrap();
        }
        request.push_str(&line);
    }
    let mut body = vec![0; n];
    buffer.read_exact(&mut body).unwrap();
    request.push_str("\r\n");
    request.push_str(std::str::from_utf8(&body).unwrap());
    request
}

fn received(requests: &Receiver<String>) -> String {
    requests.recv_timeout(Duration::from_secs(3)).unwrap()
}

fn fixture_provider(source: Source, address: String) -> Provider {
    let mut api = Provider::new(source, KEY.into(), None).unwrap();
    api.client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    api.base = format!("{address}/v1");
    api.oauth = format!("{address}/api/v2/oauth");
    api
}

#[tokio::test]
async fn studio_discovers_returned_models_and_follows_rate_limit_retry() {
    let (base, requests) = http_fixture(vec![
        ("429 Too Many Requests", "Retry-After: 0\r\n", "limit"),
        (
            "200 OK",
            "Content-Type: application/json\r\n",
            r#"{"data":[{"id":"GigaChat-4-37B-A4B"},{"id":"Embeddings"},{"id":"GigaChat-4-708B-A41B"},{"id":"GigaChat-4-37B-A4B"}]}"#,
        ),
    ]);
    let provider = fixture_provider(Source::Studio, base);
    let active = provider.models().await.unwrap();
    assert_eq!(active, ["GigaChat-4-708B-A41B", "GigaChat-4-37B-A4B"]);

    for _ in 0..2 {
        let request = received(&requests);
        assert!(request.starts_with("GET /v1/models HTTP/1.1"));
        assert!(request.contains("authorization: Bearer test-key-not-a-secret\r\n"));
    }
}

#[tokio::test]
async fn developers_refreshes_once_on_rejected_token_and_reuses_fresh_token() {
    let models = r#"{"data":[{"id":"GigaChat-2-Max"}]}"#;
    let (base, requests) = http_fixture(vec![
        (
            "200 OK",
            "Content-Type: application/json\r\n",
            r#"{"access_token":"old-test-token","expires_at":9999999999999}"#,
        ),
        ("401 Unauthorized", "", ""),
        (
            "200 OK",
            "Content-Type: application/json\r\n",
            r#"{"access_token":"fresh-test-token","expires_at":9999999999}"#,
        ),
        ("200 OK", "Content-Type: application/json\r\n", models),
        ("200 OK", "Content-Type: application/json\r\n", models),
    ]);
    let provider = fixture_provider(Source::Developers, base);
    assert_eq!(provider.models().await.unwrap(), ["GigaChat-2-Max"]);
    assert_eq!(provider.models().await.unwrap(), ["GigaChat-2-Max"]);

    let auth_request = |request: String| {
        assert!(request.starts_with("POST /api/v2/oauth HTTP/1.1"));
        assert!(request.contains("authorization: Basic test-key-not-a-secret\r\n"));
        assert!(request.contains("content-type: application/x-www-form-urlencoded\r\n"));
        assert!(request.ends_with("scope=GIGACHAT_API_PERS"));
        let rq_uid = request
            .lines()
            .find_map(|line| line.strip_prefix("rquid: "))
            .unwrap();
        assert_eq!(uuid::Uuid::parse_str(rq_uid).unwrap().get_version_num(), 4);
        rq_uid.to_string()
    };
    let first = auth_request(received(&requests));
    assert!(received(&requests).contains("authorization: Bearer old-test-token\r\n"));
    assert_ne!(auth_request(received(&requests)), first);
    for _ in 0..2 {
        assert!(received(&requests).contains("authorization: Bearer fresh-test-token\r\n"));
    }
}

#[tokio::test]
async fn terminal_http_failure_hides_reflected_secrets_and_is_not_replayed() {
    let (base, requests) = http_fixture(vec![("403 Forbidden", "", KEY)]);
    let error = fixture_provider(Source::Studio, base)
        .models()
        .await
        .unwrap_err();
    assert!(error.contains("403"));
    assert!(!error.contains(KEY));
    received(&requests);
    assert!(requests.try_recv().is_err());
}

#[tokio::test]
async fn studio_sends_chat_and_streams_visible_deltas_and_api_usage() {
    let (base, requests) = http_fixture(vec![(
        "200 OK",
        "Content-Type: text/event-stream\r\n",
        concat!(
            ": heartbeat\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"скрыто\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"При\"}}]}\r\n\r\n",
            "data: {\"choices\":[\n",
            "data: {\"delta\":{\"content\":\"вет\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":42}}\n\n",
            "data: [DONE]\n\n"
        ),
    )]);
    let mut visible = Vec::new();
    let provider = fixture_provider(Source::Studio, base);
    let reply = provider
        .complete(
            "catalogue-id",
            &[json!({"role":"user","content":"Проверка"})],
            &Options {
                temperature: Some(0.45),
                max_tokens: Some(150),
                ..Options::default()
            },
            &mut |delta| visible.push(delta),
        )
        .await
        .unwrap();
    assert_eq!(reply.text, "Привет");
    assert_eq!(reply.tokens, Some(42));
    assert_eq!(visible, ["При", "вет"]);

    let request = received(&requests);
    assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"));
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({
            "model":"catalogue-id",
            "messages":[{"role":"user","content":"Проверка"}],
            "stream":true,
            "stream_options":{"include_usage":true},
            "temperature":0.45,
            "max_tokens":150
        })
    );
}

#[tokio::test]
async fn truncated_stream_cannot_return_a_completed_tool_action() {
    let (base, _requests) = http_fixture(vec![(
        "200 OK",
        "Content-Type: text/event-stream\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"tool\\\":\\\"read\\\",\\\"path\\\":\\\"answer.txt\\\"}\"}}]}\n\n",
    )]);
    let provider = fixture_provider(Source::Studio, base);
    let result = provider
        .complete(
            "catalogue-id",
            &[json!({"role":"user","content":"fixture"})],
            &Options::default(),
            &mut |_| {},
        )
        .await;
    assert!(result.unwrap_err().contains("прерван"));
}

#[test]
fn retry_after_accepts_seconds_and_http_dates_without_sleeping_past_deadline() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
    assert_eq!(
        retry_after("Sun, 06 Nov 1994 08:49:43 GMT", now),
        Some(Duration::from_secs(6))
    );
    assert_eq!(retry_after("4", now), Some(Duration::from_secs(4)));
    assert_eq!(retry_after("bad", now), None);
}

#[tokio::test]
async fn mock_stops_when_its_pending_call_is_dropped() {
    let api = Provider::new(Source::Mock, String::new(), None).unwrap();
    let task = [json!({"role":"user","content":"GIGA_CANCEL_TEST"})];
    let options = Options::default();
    let mut emit = |_| {};
    let deadline = tokio::time::timeout(
        Duration::from_millis(20),
        api.complete("giga-harness-mock", &task, &options, &mut emit),
    );
    assert!(deadline.await.is_err());
}

#[test]
fn studio_passes_explicit_reasoning_options_without_changing_provider_defaults() {
    let source = Source::Studio;
    let model = "GigaChat-4-708B-A41B";
    let messages = &[json!({"role":"user","content":"Задача"})];
    let neutral = completion_body(
        model,
        messages,
        source,
        &Options::default(),
        CustomCapabilities::default(),
    )
    .unwrap();
    assert!(neutral.get("reasoning_effort").is_none());
    let options: Options = serde_json::from_value(json!({"reasoning_effort":"off"})).unwrap();
    let explicit = completion_body(
        model,
        messages,
        source,
        &options,
        CustomCapabilities::default(),
    )
    .unwrap();
    assert_eq!(explicit["reasoning_effort"], "off");
}

#[test]
fn joins_studio_native_action_fragments_and_rejects_multiple_actions() {
    let mut reply = Reply::default();
    let mut emit = |_: String| {};
    for chunk in [
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_123","type":"function","function":{"name":"giga_action","arguments":"{\"tool\":\"read\","}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"path\":\"README.md\"}"}}]},"finish_reason":"tool_calls"}]}),
    ] {
        apply_completion(&chunk, true, &mut reply, &mut emit).unwrap();
    }
    let call = reply.native_call.unwrap();
    assert_eq!(call.id, "call_123");
    assert_eq!(call.name, "giga_action");
    assert_eq!(
        serde_json::from_str::<Value>(&call.arguments).unwrap()["path"],
        "README.md"
    );
    let other = json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"unknown","function":{"name":"giga_action"}}]}}]});
    assert!(apply_completion(&other, true, &mut Reply::default(), &mut emit).is_err());
}

#[tokio::test]
async fn custom_openai_compatible_provider_requires_https_and_discovers_models() {
    assert!(Provider::new_with_base(
        Source::Custom,
        KEY.into(),
        None,
        Some("http://insecure.example.com/v1".into())
    )
    .is_err());

    let (base, requests) = http_fixture(vec![(
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"data":[{"id":"qwen-coder-32b"}]}"#,
    )]);
    let mut provider = Provider::new(Source::Studio, KEY.into(), None).unwrap();
    provider.source = Source::Custom;
    provider.client = Client::builder().no_proxy().build().unwrap();
    provider.base = format!("{base}/v1");
    let catalog = provider.model_catalog().await.unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, "qwen-coder-32b");
    assert!(catalog[0].verified_from_catalog);
    let _ = received(&requests);
}

#[tokio::test]
async fn catalog_falls_back_to_presets_when_endpoint_unsupported_but_fails_on_401() {
    let (base_404, _req_404) = http_fixture(vec![("404 Not Found", "", "")]);
    let provider_404 = fixture_provider(Source::Studio, base_404);
    let presets = provider_404.model_catalog().await.unwrap();
    assert!(!presets.is_empty());
    assert!(presets.iter().all(|m| !m.verified_from_catalog));
    assert!(presets.iter().any(|m| m.id == "GigaChat-4-708B-A41B"));

    let (base_401, _req_401) = http_fixture(vec![("401 Unauthorized", "", "")]);
    let provider_401 = fixture_provider(Source::Studio, base_401);
    assert!(provider_401.model_catalog().await.is_err());
}

#[test]
fn model_capabilities_reflect_tools_reasoning_and_vision() {
    let g4 = model_capabilities(Source::Studio, "GigaChat-4-708B-A41B", true);
    assert!(g4.supports_tools);
    assert!(g4.supports_reasoning);
    assert!(g4.supports_vision);

    let omni = model_capabilities(Source::Studio, "GigaChat-3.5-Omni-435B-A28B", true);
    assert!(omni.supports_vision);

    let max = model_capabilities(Source::Developers, "GigaChat-2-Max", true);
    assert!(max.supports_tools);
    assert!(!max.supports_vision);
}

#[tokio::test]
async fn worker_agent_charges_provider_attempts_and_stops_at_shared_budget() {
    use crate::{
        agent::{self, Execution, Mode},
        extensions::api_budget::{ApiBudgetConfig, ApiBudgetManager},
        store::{Run, Settings, Store},
    };
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let store = Store::open(temp.path().join("state.db")).unwrap();
    let settings = Settings {
        source: Source::Studio,
        model: "GigaChat-4-708B-A41B".into(),
        workspace: workspace.display().to_string(),
        token_limit: 100_000,
        options: Options {
            streaming: false,
            ..Options::default()
        },
        ..Settings::default()
    };
    let retry = ("503 Service Unavailable", "Retry-After: 0\r\n", "");
    let plan = (
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"choices":[{"message":{"content":"{\"plan\":\"Continue\"}"}}],"usage":{"total_tokens":50000}}"#,
    );
    let final_reply = (
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"choices":[{"message":{"content":"{\"final\":\"Done\"}"}}]}"#,
    );

    let mut budget_limit = 50_000;
    for (expected_attempts, use_worker_default) in [(2, false), (1, false), (1, true)] {
        let (base, requests) = http_fixture(vec![retry, plan, final_reply]);
        let mut provider = fixture_provider(Source::Studio, base);
        #[cfg(windows)]
        if use_worker_default {
            let models = [settings.model.clone()];
            let id = store.add_studio_key("Worker", KEY, &models).unwrap();
            provider.studio = Some(store.studio_access(Some(&id), Some(&models[0])).unwrap());
        }
        let budget = Arc::new(ApiBudgetManager::new(ApiBudgetConfig {
            total_token_budget: budget_limit,
            ..ApiBudgetConfig::default()
        }));
        let mut run = Run::new(
            "Test the model budget".into(),
            Mode::Worker,
            settings.workspace.clone(),
        );
        let mut execution = Execution::current_process(false).unwrap();
        if use_worker_default {
            run.token_limit = budget_limit + 1;
        } else {
            execution.api_budget = Some((budget.clone(), "worker".into()));
        }

        let run = agent::execute(
            &store,
            run,
            &settings,
            provider,
            execution,
            CancellationToken::new(),
            &mut |_| {},
        )
        .await;

        let observed = requests.try_iter().collect::<Vec<_>>();
        let usage = budget.snapshot();
        assert_eq!(observed.len(), expected_attempts, "{:?}", run.events);
        assert!(observed
            .iter()
            .all(|request| request.starts_with("POST /v1/chat/completions ")));
        assert_eq!(run.status, "paused", "{:?}", run.events);
        if use_worker_default {
            assert_eq!(run.stop_reason.as_deref(), Some("token_limit"));
            assert_eq!(run.tokens_used(), budget_limit);
            assert_eq!(store.get_run(&run.id).unwrap().tokens_used(), budget_limit);
            #[cfg(windows)]
            assert_eq!(store.studio_keys().unwrap()[0].requests, 1);
            continue;
        }
        assert_eq!(usage.total_requests, expected_attempts as u64);
        assert_eq!(usage.total_reserved_tokens, 0);
        assert_eq!(run.tokens_used(), usage.total_tokens_used);
        assert_eq!(run.stop_reason.as_deref(), Some("token_budget"));

        if expected_attempts == 2 {
            budget_limit = usage.total_tokens_used - 50_000;
            assert!(budget_limit > 0);
        } else {
            assert_eq!(usage.total_tokens_used, budget_limit);
        }
    }
}

#[test]
fn compatible_model_does_not_infer_features_from_its_name() {
    let model = model_capabilities(Source::Custom, "fixture-omni-reasoning", false);
    assert!(!model.supports_tools);
    assert!(!model.supports_vision);
    assert!(!model.supports_reasoning);
}

#[test]
fn compatible_stream_requests_final_usage() {
    let options = Options {
        streaming: true,
        ..Options::default()
    };
    let body = completion_body(
        "fixture-model",
        &[json!({"role":"user","content":"Hello"})],
        Source::Custom,
        &options,
        CustomCapabilities::default(),
    )
    .unwrap();
    assert_eq!(body["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn unauthenticated_local_model_catalog_uses_no_authorization_and_no_generation() {
    let (base, requests) = http_fixture(vec![(
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"data":[{"id":"local-model"}]}"#,
    )]);
    let provider = Provider::new_with_base(
        Source::Custom,
        String::new(),
        None,
        Some(format!("{base}/v1")),
    )
    .unwrap();
    assert_eq!(provider.models().await.unwrap(), ["local-model"]);
    let request = received(&requests);
    assert!(request.starts_with("GET /v1/models HTTP/1.1"));
    assert!(!request.to_ascii_lowercase().contains("\nauthorization:"));
    assert!(requests.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(custom_endpoint(Some("http://192.0.2.1:8000/v1")).is_err());
}


#[tokio::test]
async fn registered_catalog_routes_use_documented_paths_and_separate_bearer_keys() {
    for entry in catalog::PRESETS {
        let catalog::Route::Compatible { base } = entry.route else {
            continue;
        };
        if base == gemini::BASE {
            continue; // Gemini has a dedicated native catalog test.
        }
        let path = reqwest::Url::parse(base).unwrap().path().to_owned();
        let key = format!("mock-key-{}", entry.id);
        let response = r#"{"data":[{"id":"fixture-model"},{"id":"fixture-model"},{"id":"embedding-example"}]}"#;
        let (mock_base, requests) = http_fixture(vec![(
            "200 OK", "Content-Type: application/json\r\n", response,
        )]);
        let mut provider = Provider::new_with_base(Source::Custom, key.clone(), None, Some(base.into())).unwrap();
        // Substitute only the transport origin. The selected preset supplies the path and credentials.
        provider.base = format!("{mock_base}{path}");
        provider.client = Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        assert_eq!(provider.models().await.unwrap(), ["fixture-model"]);
        let request = received(&requests);
        assert!(request.starts_with(&format!("GET {path}/models HTTP/1.1")));
        assert!(request.contains(&format!("authorization: Bearer {key}\r\n")));
        assert!(requests.recv_timeout(Duration::from_millis(100)).is_err());
    }
}

#[tokio::test]
async fn claude_catalog_and_messages_use_native_headers_and_paginated_ids() {
    let events = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":8,\"output_tokens\":1}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Привет\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let (base, requests) = http_fixture(vec![
        ("200 OK", "Content-Type: application/json\r\n", r#"{"data":[{"id":"fixture-a"}],"has_more":true,"last_id":"fixture/a"}"#),
        ("200 OK", "Content-Type: application/json\r\n", r#"{"data":[{"id":"fixture-b"}],"has_more":false}"#),
        ("200 OK", "Content-Type: text/event-stream\r\n", events),
    ]);
    let mut provider = Provider::new_with_base(Source::Custom, "fixture-claude-key".into(), None, Some(anthropic::BASE.into())).unwrap();
    provider.base = format!("{base}/v1");
    provider.client = Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    assert_eq!(provider.models().await.unwrap(), ["fixture-a", "fixture-b"]);
    let messages = [json!({"role":"system","content":"Use Markdown"}), json!({"role":"user","content":"Hello"})];
    let reply = provider.complete("fixture-a", &messages, &Options::default(), &mut |_| {}).await.unwrap();
    assert_eq!(reply.text, "Привет");
    assert_eq!(reply.tokens, Some(11));
    for path in ["GET /v1/models ", "GET /v1/models?after_id=fixture%2Fa ", "POST /v1/messages "] {
        let request = received(&requests);
        assert!(request.starts_with(path), "{request}");
        assert!(request.contains("x-api-key: fixture-claude-key\r\n"));
        assert!(request.contains("anthropic-version: 2023-06-01\r\n"));
        assert!(!request.contains("\nauthorization:"));
        if path.starts_with("POST") {
            let payload: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(payload["system"], "Use Markdown");
            assert_eq!(payload["messages"][0]["content"][0]["text"], "Hello");
            assert_eq!(payload["max_tokens"], 4096);
        }
    }
}

#[test]
fn claude_stream_reassembles_fragmented_tool_json_and_requires_message_stop() {
    let mut parser = SseParser { anthropic: Some(anthropic::StreamState::default()), ..SseParser::default() };
    let stream = concat!(
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tool_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"note.txt\\\"}\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
    );
    for part in stream.as_bytes().chunks(13) {
        assert!(!parser.push(part, &mut |_| {}).unwrap());
    }
    assert!(!parser.finished);
    assert!(parser.push(b"data: {\"type\":\"message_stop\"}\n\n", &mut |_| {}).unwrap());
    let call = parser.reply.native_call.unwrap();
    assert_eq!(call.name, "read_file");
    assert_eq!(call.arguments, r#"{"path":"note.txt"}"#);
}
