use super::*;
use tempfile::TempDir;

struct IsolatedStore {
    previous: Option<PathBuf>,
    _dir: TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedStore {
    fn new(providers: Value) -> Self {
        let guard = test_store_guard();
        let dir = TempDir::new().expect("创建隔离测试目录");
        let path = dir.path().join("apikeys.json");
        fs::write(
            &path,
            serde_json::to_vec(&json!({ "providers": providers })).unwrap(),
        )
        .expect("写入隔离测试数据");
        let previous = store_override()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .replace(path);
        Self { previous, _dir: dir, _guard: guard }
    }
}

impl Drop for IsolatedStore {
    fn drop(&mut self) {
        *store_override().lock().unwrap_or_else(|p| p.into_inner()) = self.previous.take();
    }
}

#[derive(Default)]
struct ProbeCleanup(Vec<(String, ProbeFlight)>);

impl ProbeCleanup {
    fn start(&mut self, request_id: &str, scope: &str) -> ProbeFlight {
        let flight = begin_probe(request_id, scope.to_string()).expect("登记离线请求");
        self.0.push((request_id.to_string(), flight.clone()));
        flight
    }
}

impl Drop for ProbeCleanup {
    fn drop(&mut self) {
        for (request_id, flight) in &self.0 {
            finish_probe(request_id, flight);
        }
    }
}

#[test]
fn cancellation_arriving_before_worker_start_prevents_a_late_request() {
    let request = new_id("key-tools-early-cancel");
    cancel_probe(&request);
    let mut cleanup = ProbeCleanup::default();
    let flight = cleanup.start(&request, &request);
    assert!(!probe_is_current(&request, &flight));
}

#[test]
fn native_dashscope_keeps_its_endpoint_and_uses_native_envelope() {
    let endpoint = "https://offline.invalid/api/v1/services/aigc/text-generation/generation";
    let (url, body) = dashscope_request(endpoint, "offline-model");
    assert_eq!(url, endpoint);
    assert_eq!(body["input"]["messages"][0]["content"], json!("ping"));
    assert_eq!(body["parameters"]["max_tokens"], json!(1));
    assert_eq!(body["parameters"]["result_format"], json!("message"));
    assert_eq!(dashscope_request("https://offline.invalid/api/v1", "m").0, endpoint);
    assert!(!dashscope_native("https://offline.invalid/compatible-mode/v1"));
    assert!(valid_model_response("dashscope", &json!({"output":{"choices":[{"message":{"content":"ok"}}]}})));
    assert!(valid_model_response("dashscope", &json!({"output":{"choices":[{"message":{"content":[{"text":"ok"}]}}]}})));
    assert!(!valid_model_response("dashscope", &json!({"code":"InvalidApiKey","output":{"text":"not valid"}})));
}

#[test]
fn failure_categories_do_not_conflate_permissions_balance_and_authentication() {
    assert_eq!(classify_failure(403, "model permission denied").0, "permission");
    assert_eq!(classify_failure(429, "insufficient_quota").0, "balance");
    assert_eq!(classify_failure(200, "invalid_api_key").0, "auth");
    assert_eq!(classify_failure(404, "model_not_found").0, "model_not_found");
    assert_eq!(classify_failure(200, "{}").0, "protocol");
}

#[test]
fn rename_to_existing_group_preserves_both_groups_and_their_data() {
    let _store = IsolatedStore::new(json!([{
        "id": "collision", "key_groups": ["A"], "group_notes": {"A":"first","B":"second"},
        "keys": [{"id":"one","group":"A"},{"id":"two","group":"B"}],
        "group_model_catalogs": [{"group":"A","models":["one"]},{"group":"B","models":["two"]}]
    }]));
    let before = fs::read(store_file()).unwrap();
    let response = group_update(&json!({"site":"collision","op":"rename","group":"A","new_group":" B "}));
    assert_eq!(response["ok"], false);
    assert_eq!(fs::read(store_file()).unwrap(), before);
}

#[test]
fn anthropic_action_urls_accept_complete_endpoints_with_trailing_slashes() {
    let base = "https://offline.invalid/prefix/v1";
    for suffix in ["", "/", "/messages", "/messages/"] {
        let input = format!("{base}{suffix}");
        for action in ["models", "messages"] {
            assert_eq!(anthropic_url(&input, action), Some(format!("{base}/{action}")));
        }
    }
}

#[test]
fn group_names_are_matched_after_trimming_whitespace() {
    let _store = IsolatedStore::new(json!([{
        "id": "offline-trim-site", "name": "离线站点",
        "key_groups": ["  团队  "],
        "keys": [{ "id": "offline-trim-key", "key": "offline-fixture", "group": "  团队  " }],
    }]));
    let renamed = group_update(&json!({
        "site": "offline-trim-site", "op": "rename",
        "group": "团队", "new_group": "新组"
    }));
    assert_eq!(renamed["ok"], json!(true), "去空格后应能对上分组");
    let deleted = group_update(&json!({
        "site": "offline-trim-site", "op": "delete", "group": "新组"
    }));
    assert_eq!(deleted["ok"], json!(true));
    let site = read_sites().into_iter().find(|site| site["id"] == "offline-trim-site").unwrap();
    assert_eq!(site["keys"][0]["group"], json!(""));
    assert!(!site["key_groups"].as_array().unwrap().iter().any(|name| name == "新组"));
}

#[test]
fn assigning_a_new_group_registers_it_in_the_site_group_list() {
    let _store = IsolatedStore::new(json!([{
        "id": "offline-register-site", "name": "离线站点", "key_groups": [],
        "keys": [{ "id": "offline-register-key", "key": "offline-fixture", "group": "" }],
    }]));
    let (updated, misses) = update_keys_batch(
        &[("offline-register-site".into(), "offline-register-key".into())],
        &json!({ "group": "新分组" }),
    );
    assert_eq!(updated, 1);
    assert!(misses.is_empty());
    let site = read_sites().into_iter().find(|site| site["id"] == "offline-register-site").unwrap();
    assert!(site["key_groups"].as_array().unwrap().iter().any(|name| name == "新分组"),
        "改过分组后名字要登记进站点分组清单，否则下拉里看不到、刷新后还会报分组不存在");
}

#[test]
fn group_notes_are_stored_renamed_and_removed_with_the_group() {
    let _store = IsolatedStore::new(json!([{
        "id": "offline-note-site", "name": "离线站点", "key_groups": ["团队"],
        "keys": [{ "id": "offline-note-key", "key": "offline-fixture", "group": "团队" }],
    }]));
    let saved = group_update(&json!({
        "site": "offline-note-site", "op": "note", "group": "团队", "note": "给 Pot 用的"
    }));
    assert_eq!(saved["ok"], json!(true));
    let site = read_sites().into_iter().find(|site| site["id"] == "offline-note-site").unwrap();
    assert_eq!(site["group_notes"]["团队"], json!("给 Pot 用的"));

    let renamed = group_update(&json!({
        "site": "offline-note-site", "op": "rename", "group": "团队", "new_group": "工作"
    }));
    assert_eq!(renamed["ok"], json!(true));
    let site = read_sites().into_iter().find(|site| site["id"] == "offline-note-site").unwrap();
    assert_eq!(site["group_notes"]["工作"], json!("给 Pot 用的"), "改名时介绍要跟着走");

    let deleted = group_update(&json!({
        "site": "offline-note-site", "op": "delete", "group": "工作"
    }));
    assert_eq!(deleted["ok"], json!(true));
    let site = read_sites().into_iter().find(|site| site["id"] == "offline-note-site").unwrap();
    assert!(site["group_notes"].get("工作").is_none(), "删除分组时介绍要一起清掉");
}

#[test]
fn masked_listing_never_returns_the_plaintext_field() {
    let _store = IsolatedStore::new(json!([{"id":"offline-mask-site","keys":[{"id":"offline-mask-key","key":"offline-fixture-no-secret","group":"g"}]}]));
    let listing = list_masked();
    assert!(listing[0]["keys"][0].get("key").is_none());
    assert!(listing[0]["keys"][0]["masked"].is_string());
    assert_eq!(listing[0]["keys"][0]["group"], json!("g"));
}

#[test]
fn legacy_keys_normalize_to_ungrouped_without_losing_fields() {
    let mut site = json!({
        "keys": [
            { "id": "missing", "label": "旧密钥" },
            { "id": "null", "group": null },
            { "id": "invalid", "group": 7 },
            { "id": "empty", "group": "" },
            { "id": "named", "group": "工作" }
        ],
        "key_groups": ["保留空组", "保留空组", "", null],
        "group_model_catalogs": null
    });
    normalize_group_fields(&mut site);
    for index in 0..4 {
        assert_eq!(site["keys"][index]["group"], json!(""));
    }
    assert_eq!(site["keys"][0]["label"], json!("旧密钥"));
    assert_eq!(site["keys"][4]["group"], json!("工作"));
    assert_eq!(site["key_groups"], json!(["保留空组", "工作"]));
    assert_eq!(site["group_model_catalogs"], json!([]));
    let once = site.clone();
    normalize_group_fields(&mut site);
    assert_eq!(site, once);
}

#[test]
fn isolated_store_preserves_2048_grouped_keys_through_group_and_batch_operations() {
    let keys: Vec<Value> = (0..2048)
        .map(|i| json!({
            "id": format!("offline-key-{i}"),
            "key": format!("offline-fixture-only-{i}"),
            "group": "原分组",
            "label": format!("离线条目{i}")
        }))
        .collect();
    let _store = IsolatedStore::new(json!([
        {
            "id": "offline-source", "name": "离线源站点", "keys": keys,
            "key_groups": ["原分组"],
            "base_urls": [{ "url": "https://offline.invalid/v1", "format": "openai" }],
            "models_list_manual": ["manual-model"],
            "models_list": "manual-model, fetched-model",
            "managed_model_ids": ["fetched-model"],
            "group_model_catalogs": [{
                "group": "原分组", "key_id": "offline-key-1",
                "base": "https://offline.invalid/v1", "format": "openai",
                "models": ["fetched-model"]
            }]
        },
        { "id": "offline-target", "name": "离线目标站点", "keys": [] }
    ]));

    let renamed = group_update(&json!({
        "site": "offline-source", "op": "rename",
        "group": "原分组", "new_group": "新分组"
    }));
    assert_eq!(renamed["ok"], json!(true));
    let snapshot = read_sites();
    let source = &snapshot[0];
    assert_eq!(source["keys"].as_array().unwrap().len(), 2048);
    assert!(source["keys"].as_array().unwrap().iter().all(|key| key["group"] == "新分组"));
    assert_eq!(source["group_model_catalogs"][0]["group"], json!("新分组"));

    let (updated, misses) = update_keys_batch(
        &[("offline-source".into(), "offline-key-0".into())],
        &json!({ "group": "单独分组", "label": "已批量更新" }),
    );
    assert_eq!(updated, 1);
    assert!(misses.is_empty());
    let (moved, duplicates, _, misses) = move_keys_batch(
        &[("offline-source".into(), "offline-key-1".into())],
        "offline-target",
    );
    assert_eq!((moved, duplicates), (1, 0));
    assert!(misses.is_empty());
    let (removed, misses) = remove_keys_batch(&[(
        "offline-source".into(), "offline-key-2".into(),
    )]);
    assert_eq!(removed, 1);
    assert!(misses.is_empty());

    let deleted = group_update(&json!({
        "site": "offline-source", "op": "delete", "group": "新分组"
    }));
    assert_eq!(deleted["ok"], json!(true));
    let persisted = read_sites();
    let source = persisted.iter().find(|site| site["id"] == "offline-source").unwrap();
    let target = persisted.iter().find(|site| site["id"] == "offline-target").unwrap();
    let remaining = source["keys"].as_array().unwrap();
    assert_eq!(remaining.len(), 2046);
    let updated_key = remaining.iter().find(|key| key["id"] == "offline-key-0").unwrap();
    assert_eq!(updated_key["group"], json!("单独分组"));
    assert_eq!(updated_key["label"], json!("已批量更新"));
    assert!(remaining.iter().filter(|key| key["id"] != "offline-key-0")
        .all(|key| key["group"] == ""));
    assert!(!remaining.iter().any(|key| key["id"] == "offline-key-1" || key["id"] == "offline-key-2"));
    assert_eq!(source["group_model_catalogs"], json!([]));
    assert_eq!(source["models_list"], json!("manual-model"));
    assert_eq!(target["keys"].as_array().unwrap().len(), 1);
    assert_eq!(target["keys"][0]["id"], json!("offline-key-1"));
    assert_eq!(target["keys"][0]["group"], json!("新分组"));
}

#[test]
fn catalog_scope_requires_exact_group_key_url_and_protocol() {
    let catalog = json!({
        "group": "组A", "key_id": "key-a",
        "base": "https://offline.invalid/v1", "format": "openai"
    });
    assert!(catalog_scope_matches(&catalog, "组A", "key-a", "https://offline.invalid/v1", "openai"));
    for (group, key, base, format) in [
        ("组B", "key-a", "https://offline.invalid/v1", "openai"),
        ("组A", "key-b", "https://offline.invalid/v1", "openai"),
        ("组A", "key-a", "https://offline.invalid/v1/", "openai"),
        ("组A", "key-a", "https://offline.invalid/other", "openai"),
        ("组A", "key-a", "https://offline.invalid/v1", "openai-resp"),
    ] {
        assert!(!catalog_scope_matches(&catalog, group, key, base, format));
    }
    assert!(!catalog_scope_matches(&json!({}), "", "", "", ""));
}

#[test]
fn rebuilding_legacy_models_separates_manual_from_previous_managed_ids() {
    let mut site = json!({
        "models_list": "manual-a, old-managed，manual-b manual-a",
        "managed_model_ids": ["old-managed"],
        "group_model_catalogs": [{ "models": ["fresh-managed", "manual-a"] }]
    });
    rebuild_site_models(&mut site);
    assert_eq!(site["models_list_manual"], json!(["manual-a", "manual-b"]));
    assert_eq!(site["managed_model_ids"], json!(["fresh-managed", "manual-a"]));
    assert_eq!(site["models_list"], json!("manual-a, manual-b, fresh-managed"));
}

#[test]
fn replacing_catalog_models_never_accumulates_obsolete_models() {
    let mut site = json!({
        "models_list_manual": ["manual", "shared"],
        "group_model_catalogs": [{ "models": ["obsolete", "shared"] }]
    });
    rebuild_site_models(&mut site);
    for i in 0..16 {
        let current = format!("fetched-{i}");
        site["group_model_catalogs"][0]["models"] = json!([current, "shared", current]);
        rebuild_site_models(&mut site);
        assert_eq!(model_ids(&site["models_list"]), vec!["manual".to_string(), "shared".to_string(), current]);
        let snapshot = site.clone();
        rebuild_site_models(&mut site);
        assert_eq!(site, snapshot);
    }
    site["group_model_catalogs"] = json!([]);
    rebuild_site_models(&mut site);
    assert_eq!(site["models_list"], json!("manual, shared"));
    assert_eq!(site["managed_model_ids"], json!([]));
}

#[test]
fn manual_model_edits_preserve_explicit_overlap_without_promoting_catalog_ids() {
    let mut site = json!({
        "models_list_manual": ["shared", "removed-manual"],
        "managed_model_ids": ["shared", "catalog-only"],
        "group_model_catalogs": [{ "models": ["shared", "catalog-only"] }]
    });
    sync_manual_models(&mut site, &json!("shared, catalog-only, new-manual"));
    assert_eq!(model_ids(&site["models_list_manual"]).len(), 2);
    site["group_model_catalogs"] = json!([]);
    rebuild_site_models(&mut site);
    let manual = model_ids(&site["models_list"]);
    assert!(manual.iter().any(|id| id == "shared"));
    assert!(manual.iter().any(|id| id == "new-manual"));
    assert!(!manual.iter().any(|id| id == "catalog-only" || id == "removed-manual"));
}

#[test]
fn catalog_deduplication_keeps_latest_snapshot_and_distinct_protocols() {
    let mut site = json!({ "group_model_catalogs": [
        { "group": "g", "key_id": "k", "base": "https://offline.invalid/v1", "format": "openai", "checked_at": "2026-01-02 00:00:00", "models": ["new"] },
        { "group": "g", "key_id": "k", "base": "https://offline.invalid/v1", "format": "openai", "checked_at": "2026-01-01 00:00:00", "models": ["old"] },
        { "group": "g", "key_id": "k", "base": "https://offline.invalid/v1", "format": "openai-resp", "checked_at": "2026-01-01 00:00:00", "models": ["responses"] }
    ] });
    deduplicate_catalogs(&mut site);
    let catalogs = site["group_model_catalogs"].as_array().unwrap();
    assert_eq!(catalogs.len(), 2);
    assert_eq!(catalogs[0]["models"], json!(["new"]));
    assert_eq!(catalogs[1]["models"], json!(["responses"]));
    let snapshot = site.clone();
    deduplicate_catalogs(&mut site);
    assert_eq!(site, snapshot);
}

#[test]
fn model_catalog_accepts_supported_shapes_and_deduplicates_ids() {
    let openai = r#"{"data":[{"id":"model-a"},{"id":"model-a"},{"id":" model-b "},{"id":""},{"unrelated":true}]}"#;
    assert_eq!(parse_model_catalog(openai).unwrap(), vec!["model-a", "model-b"]);
    let named = r#"{"models":[{"name":"models/model-a"},{"name":"models/model-b"},{"id":"model-a"}]}"#;
    assert_eq!(parse_model_catalog(named).unwrap(), vec!["model-a", "model-b"]);
}

#[test]
fn model_catalog_rejects_html_errors_empty_or_unrecognized_payloads() {
    for body in [
        "<html><body>登录页面</body></html>", "", "null", "[]", "{}",
        r#"{"data":[]}"#, r#"{"models":[]}"#,
        r#"{"data":[{"id":" "},{"name":""},{}]}"#,
        r#"{"data":"not-an-array"}"#,
        r#"{"error":{"message":"unauthorized"},"data":[{"id":"must-not-pass"}]}"#,
    ] {
        assert!(parse_model_catalog(body).is_err(), "不应接受：{body}");
    }
}

#[test]
fn model_response_rejects_html_errors_and_empty_text_even_with_success_shape() {
    for format in ["openai", "openai-resp", "anthropic"] {
        for body in [
            Value::Null, json!("<html>登录页面</html>"), json!({}),
            json!({ "choices": [], "output": [], "content": [] }),
            json!({
                "choices": [{ "message": { "content": " \n\t" } }],
                "output_text": " ",
                "output": [{ "content": [{ "type": "output_text", "text": " " }] }],
                "content": [{ "type": "text", "text": " " }]
            }),
            json!({
                "error": { "message": "失败" },
                "choices": [{ "message": { "content": "不应通过" } }],
                "output_text": "不应通过",
                "content": [{ "type": "text", "text": "不应通过" }]
            }),
        ] {
            assert!(!valid_model_response(format, &body), "不应接受 {format}：{body}");
        }
    }
}

#[test]
fn chat_response_requires_nonempty_assistant_message_text() {
    assert!(valid_model_response("openai", &json!({
        "id": "offline-chat", "object": "chat.completion",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "pong" }, "finish_reason": "stop" }]
    })));
    assert!(!valid_model_response("openai", &json!({ "choices": [{ "text": "不是聊天消息" }] })));
}

#[test]
fn responses_response_accepts_top_level_or_output_block_text() {
    assert!(valid_model_response("openai-resp", &json!({
        "id": "offline-response", "object": "response", "status": "completed",
        "output_text": "pong"
    })));
    assert!(valid_model_response("openai-resp", &json!({
        "id": "offline-response", "object": "response", "status": "completed",
        "output": [{ "type": "message", "role": "assistant", "content": [
            { "type": "output_text", "text": "pong" }
        ] }]
    })));
    assert!(!valid_model_response("openai-resp", &json!({
        "output": [{ "content": [{ "type": "reasoning", "text": "只有推理" }] }]
    })));
}

#[test]
fn anthropic_response_accepts_text_but_not_tool_or_thinking_only_blocks() {
    assert!(valid_model_response("anthropic", &json!({
        "id": "offline-message", "type": "message", "role": "assistant",
        "stop_reason": "end_turn",
        "content": [{ "type": "text", "text": "pong" }]
    })));
    assert!(!valid_model_response("anthropic", &json!({ "content": [
        { "type": "thinking", "thinking": "只有推理" },
        { "type": "tool_use", "id": "offline-tool", "name": "offline", "input": {} }
    ] })));
}

#[test]
fn same_site_url_can_match_multiple_explicitly_registered_protocols() {
    let base = "https://offline.invalid/v1";
    let site = json!({ "base_urls": [
        { "url": base, "format": "openai" },
        { "url": base, "format": "openai-resp" },
        { "url": base, "format": "anthropic" }
    ] });
    let key = json!({ "id": "offline-key" });
    for format in ["openai", "openai-resp", "anthropic"] {
        assert!(endpoint_matches(&site, &key, base, format));
    }
    assert!(!endpoint_matches(&site, &key, base, "dashscope"));
    assert!(!endpoint_matches(&site, &key, base, "unsupported"));
    assert!(!endpoint_matches(&site, &key, "https://offline.invalid/v1/", "openai"));
}

#[test]
fn key_specific_base_and_protocol_do_not_inherit_other_keys_endpoints() {
    let shared = "https://offline.invalid/shared";
    let own = "https://offline.invalid/private";
    let other = "https://offline.invalid/other";
    let site = json!({ "base_urls": [{ "url": shared, "format": "openai" }] });
    let key = json!({ "base_url": own, "base_format": "anthropic" });
    let other_key = json!({ "base_url": other, "base_format": "openai-resp" });
    assert!(endpoint_matches(&site, &key, own, "anthropic"));
    assert!(!endpoint_matches(&site, &key, own, "openai"));
    assert!(!endpoint_matches(&site, &key, shared, "openai"));
    assert!(!endpoint_matches(&site, &other_key, own, "anthropic"));
    assert!(!endpoint_matches(&site, &json!({}), own, "anthropic"));
    assert_eq!(base_and_fmt(&site, &key), (own.to_string(), "anthropic".to_string()));
}

#[test]
fn cancelling_a_request_invalidates_only_that_flight_and_is_idempotent() {
    let mut cleanup = ProbeCleanup::default();
    let request = new_id("key-tools-cancel");
    let independent = new_id("key-tools-independent");
    let flight = cleanup.start(&request, &request);
    let unaffected = cleanup.start(&independent, &independent);
    assert!(probe_is_current(&request, &flight));
    assert_eq!(cancel_probe(&request)["ok"], json!(true));
    assert!(flight.cancelled.load(Ordering::Acquire));
    assert!(!probe_is_current(&request, &flight));
    assert!(probe_is_current(&independent, &unaffected));
    assert_eq!(cancel_probe(&request)["ok"], json!(true));
    finish_probe(&request, &flight);
    assert_eq!(cancel_probe(&request)["ok"], json!(true));
}

#[test]
fn latest_generation_wins_and_old_completion_cannot_remove_new_request() {
    let mut cleanup = ProbeCleanup::default();
    let scope = new_id("key-tools-scope");
    let first_id = new_id("key-tools-first");
    let second_id = new_id("key-tools-second");
    let first = cleanup.start(&first_id, &scope);
    let second = cleanup.start(&second_id, &scope);
    assert!(second.generation > first.generation);
    assert!(!probe_is_current(&first_id, &first));
    assert!(probe_is_current(&second_id, &second));
    finish_probe(&first_id, &first);
    assert!(probe_is_current(&second_id, &second));

    let replacement = cleanup.start(&second_id, &scope);
    assert!(!probe_is_current(&second_id, &second));
    finish_probe(&second_id, &second);
    assert!(probe_is_current(&second_id, &replacement));
    finish_probe(&second_id, &replacement);
    assert!(!probe_is_current(&second_id, &replacement));
    assert!(begin_probe(" \t", scope).is_none());
}

#[test]
fn missing_or_whitespace_model_returns_before_config_access_or_network_probe() {
    for model in [Value::Null, json!(""), json!(" \n\t ")] {
        let request_id = new_id("key-tools-no-model");
        let result = key_probe_once(&json!({
            "site": "offline-nonexistent-site", "id": "offline-nonexistent-key",
            "base": "offline-no-endpoint", "format": "openai",
            "model": model, "request_id": request_id
        }));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["category"], json!("model_required"));
        assert_eq!(result["elapsed_ms"], json!(0));
        assert!(result["http_status"].is_null());
        assert_eq!(result["model"], json!(""));
        assert!(!probe_flights().lock().unwrap_or_else(|p| p.into_inner())
            .contains_key(&request_id));
    }
}

#[test]
fn new_site_merges_into_existing_site_with_the_same_endpoint_family() {
    let _store = IsolatedStore::new(json!([{
        "id": "p-existing", "name": "云知声", "kind": "official", "keys": [],
        "base_urls": [{ "format": "openai", "url": "https://maas-api.unisound.com/v1/chat/completions" }]
    }]));

    // 站点名不同、地址同族：并进已有站点，不另建一条。
    let (ok, _, site_id) = upsert_site(&json!({
        "id": "", "name": "Unisound MaaS", "kind": "official", "keys": [],
        "base_urls": [{ "format": "openai", "url": "https://maas-api.unisound.com/v1" }]
    }));

    assert!(ok);
    assert_eq!(site_id, "p-existing");
    let sites = list_masked();
    assert_eq!(sites.len(), 1, "地址同族应并站，不该多出一条站点");
    assert_eq!(sites[0]["name"], json!("Unisound MaaS"), "并站时站点元信息以新提交的为准");
}

#[test]
fn merging_by_endpoint_keeps_the_keys_and_endpoints_that_were_already_there() {
    let _store = IsolatedStore::new(json!([{
        "id": "p-existing", "name": "云知声", "kind": "official",
        "base_urls": [
            { "format": "openai", "url": "https://maas-api.unisound.com/v1/chat/completions" },
            { "format": "anthropic", "url": "https://maas-api.unisound.com/anthropic" }
        ],
        "keys": [{ "id": "k-old", "label": "主用", "key": "sk-old-test-0001", "group": "团队" }]
    }]));

    // 连点第二次：弹窗里还是空 id，Base URL 行填的是裸域名。
    let (ok, _, _) = upsert_site(&json!({
        "id": "", "name": "云知声", "kind": "official", "keys": [],
        "base_urls": [{ "format": "openai", "url": "https://maas-api.unisound.com/v1/chat/completions" }]
    }));

    assert!(ok);
    let sites = list_masked();
    assert_eq!(sites.len(), 1, "连点第二次不该建出重复站点");
    let site = &sites[0];
    assert_eq!(site["key_count"], json!(1), "并站不该丢掉已有的密钥");
    let bases = site["base_urls"].as_array().expect("接入点列表");
    assert_eq!(bases.len(), 2, "已有的 Anthropic 接入点应保留");
    assert!(bases.iter().any(|b| b["format"] == json!("anthropic")));
}

#[test]
fn a_site_without_any_endpoint_still_merges_only_by_name() {
    let _store = IsolatedStore::new(json!([{
        "id": "p-legacy", "name": "旧站", "kind": "relay", "keys": [], "base_urls": []
    }]));

    let (_, _, same_name) = upsert_site(&json!({
        "id": "", "name": "旧站", "kind": "relay", "keys": [], "base_urls": []
    }));
    let (_, _, other_name) = upsert_site(&json!({
        "id": "", "name": "另一个没有地址的站", "kind": "relay", "keys": [], "base_urls": []
    }));

    assert_eq!(same_name, "p-legacy", "没有地址时仍按站点名并站");
    assert_ne!(other_name, "p-legacy", "名字和地址都不同才是新站");
}
