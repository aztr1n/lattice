// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::models::test_support::{list_query, target_query};

fn cache(dir: &Path, source: &serde_json::Value) {
    std::fs::create_dir_all(dir.join("cache")).unwrap();
    std::fs::write(
        dir.join("cache/models.json"),
        serde_json::to_vec(source).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn account_candidates_use_catalog_membership_and_shared_openai_metadata() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        directory.path(),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(directory.path().join("providers.toml"), "[providers.chatgpt.models.known]\ncontext=4321\neffort=['high','low']\n[providers.chatgpt.models.known.cost]\ninput=0\n[providers.chatgpt.models.only-handwritten]\noutput=123\n").unwrap();
    cache(
        directory.path(),
        &json!({"openai":{"models":{
            "known":{"id":"known","name":"Public name","limit":{"context":100,"output":200},"reasoning":true,"reasoning_options":[{"type":"effort","values":["low","medium","high"]}],"cost":{"input":1,"output":2}},
            "retired":{"id":"retired","status":"deprecated"},
            "public-only":{"id":"public-only","limit":{"context":321}}
        }}}),
    );
    let path = directory.path().join("cache/chatgpt-models.json");
    std::fs::write(
        &path,
        json!({"version":1,"fetched_at":"2020-01-01T00:00:00Z","models":[
            {"slug":"unknown","display_name":"Account unknown"},
            {"slug":"retired","display_name":"Account retired"},
            {"slug":"known","display_name":"Account known"}
        ]})
        .to_string(),
    )
    .unwrap();
    let candidates =
        crate::model_candidates(directory.path(), &list_query(Some("chatgpt"), false)).unwrap();
    assert!(candidates.warnings.is_empty());
    assert_eq!(
        candidates
            .models
            .iter()
            .map(|model| model.model.as_str())
            .collect::<Vec<_>>(),
        vec!["known", "unknown"]
    );
    let known = &candidates.models[0];
    assert_eq!(known.name.as_deref(), Some("Account known"));
    assert_eq!((known.context, known.output), (Some(4321), Some(200)));
    assert_eq!(known.supported_efforts, vec![Effort::Low, Effort::High]);
    assert_eq!(known.cost.as_ref().unwrap().input, Some(0.0));
    assert_eq!(known.cost.as_ref().unwrap().output, Some(2.0));
    assert_eq!(
        known.availability,
        crate::Availability::Unconfigured {
            requirement: crate::ConfigurationRequirement::ChatgptLogin
        }
    );
    let unknown = &candidates.models[1];
    assert_eq!(unknown.name.as_deref(), Some("Account unknown"));
    assert_eq!(
        (unknown.context, unknown.output, unknown.cost.as_ref()),
        (None, None, None)
    );
    assert!(unknown.supported_efforts.is_empty());
    for target in [
        "chatgpt/retired",
        "chatgpt/public-only",
        "chatgpt/org/unknown",
    ] {
        assert_eq!(
            crate::model_candidates(directory.path(), &target_query(target))
                .unwrap()
                .models
                .len(),
            1
        );
    }
    // 坏目录按缺目录处理：未登录时不提示，已经登录时说明原因。
    std::fs::write(&path, "{bad").unwrap();
    let invalid =
        crate::model_candidates(directory.path(), &list_query(Some("chatgpt"), false)).unwrap();
    assert!(invalid.models.is_empty());
    assert!(invalid.warnings.is_empty());
    let auth = directory.path().join("auth.json");
    std::fs::write(&auth, json!({"version":1,"providers":{"chatgpt":{
        "type":"chatgpt","host_id":"host","client_id":"client",
        "account":{"subject":"subject","email":"user@example.com"},
        "tokens":{"access_token":"access-secret","refresh_token":"refresh-secret","id_token":"id-secret",
            "expires_at":"2020-01-01T00:00:00+00:00","scopes":["chatgpt.tokens.use.direct"]}
    }}}).to_string()).unwrap();
    std::fs::set_permissions(
        &auth,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
    )
    .unwrap();
    let invalid =
        crate::model_candidates(directory.path(), &list_query(Some("chatgpt"), false)).unwrap();
    assert!(invalid.models.is_empty());
    assert!(matches!(
        invalid.warnings.as_slice(),
        [warning] if warning.provider.as_deref() == Some("chatgpt")
            && warning.message.starts_with("ChatGPT account model directory is unavailable: ")
    ));
    std::fs::write(
        &path,
        json!({"version":1,"fetched_at":"2020-01-01T00:00:00Z","models":[]}).to_string(),
    )
    .unwrap();
    let empty =
        crate::model_candidates(directory.path(), &list_query(Some("chatgpt"), false)).unwrap();
    assert!(empty.models.is_empty());
    assert!(empty.warnings.is_empty());
}

#[test]
fn candidates_merge_metadata_filter_deprecated_and_report_missing_catalogs() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        directory.path(),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(directory.path().join("providers.toml"), "[providers.local]\nprotocol='chat-completions'\nbase_url='http://localhost:1'\nauth='none'\ncatalog='custom-catalog'\n[providers.local.models.active]\ncontext=456\n[providers.local.models.broken]\neffort=['low']\n[providers.local.models.broken.features]\nthinking_toggle='enable-thinking'\n[providers.local.models.retired-broken]\neffort=['low']\n[providers.local.models.retired-broken.features]\nthinking_toggle='enable-thinking'\n[providers.empty]\nprotocol='chat-completions'\nbase_url='http://localhost:2'\ncatalog='absent-catalog'\n[providers.empty.models.handwritten]\noutput=12\n").unwrap();
    cache(
        directory.path(),
        &json!({"custom-catalog":{"models":{
            "active":{"id":"active","limit":{"context":123,"output":45},"cost":{"input":1,"output":2}},
            "old":{"id":"old","status":"deprecated","reasoning_options":[{"type":"effort","values":["high","none"]}]},
            "retired-broken":{"id":"retired-broken","status":"deprecated"}
        }}}),
    );
    // 手写档位无效的模型单独标出；已弃用的 retired-broken 同样无效，但先被滤掉，不出现也不报错。
    let candidates =
        crate::model_candidates(directory.path(), &list_query(Some("local"), false)).unwrap();
    assert_eq!(candidates.models.len(), 2);
    let broken = &candidates.models[1];
    assert_eq!(broken.model, "broken");
    assert!(broken.supported_efforts.is_empty());
    assert!(matches!(
        &broken.availability,
        crate::Availability::Invalid { reason }
            if reason.contains("thinking_toggle") && reason.contains("model \"broken\"")
    ));
    let model = &candidates.models[0];
    assert_eq!(
        (model.provider.as_str(), model.model.as_str()),
        ("local", "active")
    );
    assert_eq!((model.context, model.output), (Some(456), Some(45)));
    assert_eq!(model.cost.as_ref().unwrap().input, Some(1.0));
    assert_eq!(model.availability, crate::Availability::Ready);
    let empty =
        crate::model_candidates(directory.path(), &list_query(Some("empty"), false)).unwrap();
    assert_eq!(empty.models[0].model, "handwritten");
    assert_eq!(
        empty.models[0].availability,
        crate::Availability::Unconfigured {
            requirement: crate::ConfigurationRequirement::ApiKey
        }
    );
    assert!(
        empty
            .warnings
            .iter()
            .any(|warning| warning.provider.as_deref() == Some("empty")
                && warning.message.contains("absent-catalog"))
    );
    // 全量列表包含 Ready / Unconfigured / Invalid 三种状态；ready_only 去掉不可用项且不残留被跳过 provider 的警告。
    let all = crate::model_candidates(directory.path(), &list_query(None, false)).unwrap();
    assert!(
        all.models
            .iter()
            .any(|m| m.provider == "local" && m.model == "active" && m.availability.is_ready())
    );
    assert!(all.models.iter().any(|m| {
        m.provider == "empty"
            && m.model == "handwritten"
            && matches!(m.availability, crate::Availability::Unconfigured { .. })
    }));
    assert!(all.models.iter().any(|m| {
        m.provider == "local"
            && m.model == "broken"
            && matches!(m.availability, crate::Availability::Invalid { .. })
    }));
    assert!(
        all.warnings
            .iter()
            .any(|warning| warning.provider.as_deref() == Some("empty"))
    );
    let ready_only = crate::model_candidates(directory.path(), &list_query(None, true)).unwrap();
    assert_eq!(
        ready_only
            .models
            .iter()
            .map(|m| format!("{}/{}", m.provider, m.model))
            .collect::<Vec<_>>(),
        vec!["local/active"]
    );
    assert!(ready_only.warnings.is_empty());
    // 未登录时没有账号目录，也不提示登录。
    let chatgpt =
        crate::model_candidates(directory.path(), &list_query(Some("chatgpt"), false)).unwrap();
    assert!(chatgpt.models.is_empty());
    assert!(chatgpt.warnings.is_empty());
    let retired = crate::model_candidates(directory.path(), &target_query("local/old")).unwrap();
    assert_eq!(retired.models.len(), 1);
    assert_eq!(retired.models[0].model, "old");
    assert_eq!(
        retired.models[0].supported_efforts,
        vec![Effort::Off, Effort::High]
    );
    // 精确查询与列表一致：返回带诊断的候选，不让查询失败。
    let exact = crate::model_candidates(directory.path(), &target_query("local/retired-broken"))
        .unwrap()
        .models;
    assert_eq!(exact.len(), 1);
    assert!(exact[0].supported_efforts.is_empty());
    assert!(matches!(
        exact[0].availability,
        crate::Availability::Invalid { .. }
    ));
    let unknown =
        crate::model_candidates(directory.path(), &target_query("local/org/unknown")).unwrap();
    assert_eq!(
        serde_json::to_value(&unknown.models).unwrap(),
        json!([{
            "provider":"local", "model":"org/unknown", "name":null,
            "context":null, "output":null, "input":null, "supported_efforts":[], "cost":null,
            "availability":{"status":"ready"}
        }])
    );
    let subscription =
        crate::model_candidates(directory.path(), &target_query("chatgpt/unknown")).unwrap();
    assert_eq!(subscription.models.len(), 1);
    assert_eq!(subscription.models[0].provider, "chatgpt");
    assert!(subscription.models[0].supported_efforts.is_empty());
    assert!(subscription.warnings.is_empty());
    for query in [
        target_query("missing/model"),
        list_query(Some("missing"), false),
    ] {
        let error = crate::model_candidates(directory.path(), &query).unwrap_err();
        assert!(
            matches!(&error, crate::LlmError::Config { message } if message.contains("available providers:")),
            "{error}"
        );
    }
    std::fs::write(directory.path().join("auth.json"), "{invalid").unwrap();
    std::fs::set_permissions(
        directory.path().join("auth.json"),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
    )
    .unwrap();
    let invalid =
        crate::model_candidates(directory.path(), &target_query("empty/unknown")).unwrap();
    assert!(matches!(
        invalid.models[0].availability,
        crate::Availability::Invalid { .. }
    ));
    assert!(
        !invalid
            .warnings
            .iter()
            .any(|warning| warning.provider.is_none())
    );
    assert!(
        invalid
            .warnings
            .iter()
            .any(|warning| warning.provider.as_deref() == Some("empty")
                && warning.message.contains("absent-catalog"))
    );
    let ready_with_bad_auth =
        crate::model_candidates(directory.path(), &list_query(None, true)).unwrap();
    assert_eq!(
        ready_with_bad_auth
            .models
            .iter()
            .map(|m| format!("{}/{}", m.provider, m.model))
            .collect::<Vec<_>>(),
        vec!["local/active"]
    );
    assert!(ready_with_bad_auth.warnings.is_empty());
    let no_auth =
        crate::model_candidates(directory.path(), &target_query("local/unknown")).unwrap();
    assert_eq!(no_auth.models[0].availability, crate::Availability::Ready);
}

#[test]
fn candidates_follow_builtin_order_before_custom_provider_ids() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("providers.toml"),
        r#"
[providers.zzz]
protocol='chat-completions'
base_url='http://localhost:1'
auth='none'
[providers.zzz.models.sort-a]
[providers.openai]
catalog='sort-catalog'
[providers.openai.models.sort-z]
[providers.openai.models.sort-a]
[providers.xai.models.sort-a]
[providers.anthropic.models.sort-a]
[providers.aaa]
protocol='chat-completions'
base_url='http://localhost:1'
auth='none'
catalog='sort-catalog'
[providers.aaa.models.sort-z]
[providers.aaa.models.sort-a]
"#,
    )
    .unwrap();
    cache(
        directory.path(),
        &json!({"sort-catalog":{"models":{
            "sort-a":{"id":"sort-a", "name":"Z Model"},
            "sort-z":{"id":"sort-z", "name":"A Model"}
        }}}),
    );
    let candidates = crate::model_candidates(directory.path(), &list_query(None, false)).unwrap();
    let names: Vec<_> = candidates
        .models
        .iter()
        .filter(|model| model.model.as_str().starts_with("sort-"))
        .map(|model| format!("{}/{}", model.provider, model.model))
        .collect();
    assert_eq!(
        names,
        [
            "openai/sort-a",
            "openai/sort-z",
            "anthropic/sort-a",
            "xai/sort-a",
            "aaa/sort-a",
            "aaa/sort-z",
            "zzz/sort-a"
        ]
    );
}

#[test]
fn conversion_keeps_only_the_allowlist_and_preserves_raw_reasoning() {
    let source = json!({
        "openai": {
            "id": "openai", "name": "ignored", "env": ["OTHER_KEY"],
            "api": "https://untrusted.invalid", "protocol": "ignored",
            "models": {"m": {
                "id": "m", "name": "Model", "limit": {"context": 123, "output": 45, "input": 100},
                "reasoning": true,
                "reasoning_options": [{"type": "future", "values": ["default", "none"], "custom": {"z": 1, "a": 2}}],
                "tool_call": false, "modalities": {"input": ["text", "image"], "output": ["text"]},
                "cost": {"input": 1, "output": 2, "cache_read": 0.1, "cache_write": 3, "reasoning": 4,
                         "tiers": [], "context_over_200k": {"input": 10}},
                "status": "deprecated", "endpoint": "https://untrusted.invalid",
                "env": ["OTHER_KEY"], "protocol": "ignored", "effort": ["max"],
                "features": {"reasoning_replay": "reasoning-content"}, "attachment": true
            }}
        },
        "not-built-in": false
    });
    let normalized = snapshot_from_json(&serde_json::to_vec(&source).unwrap()).unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&normalized).unwrap();
    assert_eq!(
        actual,
        json!({"openai": {"models": {"m": {
            "id": "m", "name": "Model", "limit": {"context": 123, "output": 45},
            "reasoning": true, "reasoning_options": source["openai"]["models"]["m"]["reasoning_options"],
            "tool_call": false, "modalities": {"input": ["text", "image"]},
            "cost": {"input": 1.0, "output": 2.0, "cache_read": 0.1, "cache_write": 3.0},
            "status": "deprecated"
        }}}})
    );
    assert_eq!(snapshot_from_json(&normalized).unwrap(), normalized);
    assert_eq!(normalized.last(), Some(&b'\n'));
}

#[test]
fn conversion_is_stable_across_input_order_and_rejects_invalid_selected_entries() {
    let a = br#"{"openai":{"models":{"z":{"id":"z"},"a":{"id":"a","reasoning_options":[{"z":1,"a":2}]}}},"google":{"models":{}}}"#;
    let b = br#"{"google":{"models":{}},"openai":{"models":{"a":{"reasoning_options":[{"a":2,"z":1}],"id":"a"},"z":{"id":"z"}}}}"#;
    assert_eq!(
        snapshot_from_json(a).unwrap(),
        snapshot_from_json(b).unwrap()
    );
    assert!(
        snapshot_from_json(br#"{"openai":{"models":{"bad":{"id":"bad","tool_call":"yes"}}}}"#)
            .is_err()
    );
}

#[test]
fn missing_unreadable_or_invalid_cache_uses_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::builtins();
    let provider = registry.get("openai").unwrap();
    let baseline = Metadata::load(dir.path()).merge(provider);
    assert!(!baseline.is_empty());
    std::fs::create_dir_all(dir.path().join("cache/models.json")).unwrap();
    assert_eq!(Metadata::load(dir.path()).merge(provider), baseline);
    std::fs::remove_dir(dir.path().join("cache/models.json")).unwrap();
    for source in [
        "not json",
        r#"{"openai":{"models":{"m":{"id":"m","limit":{"context":"invalid"}}}}}"#,
    ] {
        std::fs::write(dir.path().join("cache/models.json"), source).unwrap();
        assert_eq!(Metadata::load(dir.path()).merge(provider), baseline);
    }
}

#[test]
fn positional_records_are_invalid_and_the_cache_falls_back_to_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::builtins();
    let provider = registry.get("openai").unwrap();
    let baseline = Metadata::load(dir.path()).merge(provider);
    for (record, source) in [
        ("catalog", json!({"openai": [{}]})),
        ("model", json!({"openai": {"models": {"m": ["m"]}}})),
        (
            "limit",
            json!({"openai": {"models": {"m": {"id": "m", "limit": [123, 45]}}}}),
        ),
        (
            "cost",
            json!({"openai": {"models": {"m": {"id": "m", "cost": [1, 2, 3, 4, 5]}}}}),
        ),
        (
            "modalities",
            json!({"openai": {"models": {"m": {"id": "m", "modalities": [["text"]]}}}}),
        ),
    ] {
        let bytes = serde_json::to_vec(&source).unwrap();
        assert!(
            snapshot_from_json(&bytes).is_err(),
            "{record} must be an object"
        );
        cache(dir.path(), &source);
        assert_eq!(
            Metadata::load(dir.path()).merge(provider),
            baseline,
            "{record}"
        );
    }
}

#[test]
fn cache_replaces_whole_entries_and_missing_catalogs_fall_back() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::builtins();
    let openai = registry.get("openai").unwrap();
    let anthropic = registry.get("anthropic").unwrap();
    let snapshot = Metadata::load(dir.path());
    let snapshot_models = snapshot.merge(openai);
    let id = snapshot_models.keys().next().unwrap();
    cache(dir.path(), &json!({"openai": {"models": {id: {"id": id}}}}));
    let metadata = Metadata::load(dir.path());
    let models = metadata.merge(openai);
    assert_eq!(models.len(), 1);
    assert_eq!(models[id].limit, None);
    assert_eq!(models[id].cost, None);
    assert_eq!(models[id].tool_call, Some(true));
    assert_eq!(metadata.merge(anthropic), snapshot.merge(anthropic));
    cache(dir.path(), &json!({"openai": {"models": {}}}));
    assert!(Metadata::load(dir.path()).merge(openai).is_empty());
}

#[test]
fn cached_custom_catalogs_are_loaded_without_a_registry_filter() {
    let dir = tempfile::tempdir().unwrap();
    cache(
        dir.path(),
        &json!({"togetherai": {"models": {
            "org/model": {"id": "org/model", "limit": {"context": 32768},
                          "endpoint": "https://untrusted.invalid", "env": ["OTHER_KEY"]}
        }}}),
    );
    let metadata = Metadata::load(dir.path());
    let registry = ProviderRegistry::parse(
        "providers.toml",
        r#"
        [providers.custom]
        protocol = "chat-completions"
        base_url = "https://example.com/v1"
        catalog = "togetherai"
        [providers.missing]
        protocol = "chat-completions"
        base_url = "https://example.com/v1"
        catalog = "does-not-exist"
    "#,
    )
    .unwrap();
    let models = metadata.merge(registry.get("custom").unwrap());
    assert_eq!(models.len(), 1);
    assert_eq!(
        models["org/model"].limit.as_ref().unwrap().context,
        Some(32768)
    );
    assert!(metadata.merge(registry.get("missing").unwrap()).is_empty());
}

#[test]
fn an_invalid_custom_catalog_invalidates_the_entire_cache() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::builtins();
    let provider = registry.get("openai").unwrap();
    let baseline = Metadata::load(dir.path()).merge(provider);
    cache(
        dir.path(),
        &json!({
            "openai": {"models": {"cached": {"id": "cached"}}},
            "togetherai": [{}]
        }),
    );
    assert_eq!(Metadata::load(dir.path()).merge(provider), baseline);
}

#[test]
fn handwritten_values_override_individual_fields_and_can_define_models_alone() {
    let dir = tempfile::tempdir().unwrap();
    cache(
        dir.path(),
        &json!({"openai": {"models": {
            "m": {"id": "m", "name": "Remote name", "limit": {"context": 100, "output": 50},
                  "reasoning": true, "reasoning_options": [{"type": "toggle"}], "tool_call": true,
                  "modalities": {"input": ["text"]}, "status": "deprecated",
                  "cost": {"input": 1, "output": 2, "cache_read": 3, "cache_write": 4, "reasoning": 5}},
            "n": {"id": "n", "reasoning": false, "tool_call": false, "limit": {"context": 200, "output": 60},
                  "cost": {"input": 1, "output": 2, "cache_read": 3, "cache_write": 4}}
        }}}),
    );
    let registry = ProviderRegistry::parse(
        "providers.toml",
        r#"
        [providers.openai.models.m]
        context = 999
        reasoning = false
        effort = ["off", "high"]
        tools = false
        cost = { output = 0.0, cache_write = 7.0 }
        [providers.openai.models.n]
        output = 90
        reasoning = true
        tools = true
        cost = { input = 8.0, cache_read = 9.0 }
        [providers.openai.models.only]
        output = 12
        reasoning = true
        [providers.openai.models.empty]
    "#,
    )
    .unwrap();
    let models = Metadata::load(dir.path()).merge(registry.get("openai").unwrap());
    let m = &models["m"];
    assert_eq!(
        m.limit,
        Some(Limits {
            context: Some(999),
            output: Some(50)
        })
    );
    assert_eq!(
        m.cost,
        Some(Cost {
            input: Some(1.0),
            output: Some(0.0),
            cache_read: Some(3.0),
            cache_write: Some(7.0)
        })
    );
    assert_eq!(m.effort, Some(vec![Effort::Off, Effort::High]));
    assert_eq!(m.tool_call, Some(false));
    assert_eq!(m.name.as_deref(), Some("Remote name"));
    assert_eq!(m.status.as_deref(), Some("deprecated"));
    assert_eq!(m.reasoning, Some(false));
    assert_eq!(m.reasoning_options, Some(json!([{"type": "toggle"}])));
    assert_eq!(
        m.modalities.as_ref().unwrap().input,
        Some(vec!["text".into()])
    );
    let n = &models["n"];
    assert_eq!(
        n.limit,
        Some(Limits {
            context: Some(200),
            output: Some(90)
        })
    );
    assert_eq!(
        n.cost,
        Some(Cost {
            input: Some(8.0),
            output: Some(2.0),
            cache_read: Some(9.0),
            cache_write: Some(4.0)
        })
    );
    assert_eq!(n.tool_call, Some(true));
    assert_eq!(n.reasoning, Some(true));
    assert_eq!(n.effort, None);
    let only = &models["only"];
    assert_eq!(only.id, "only");
    assert_eq!(
        only.limit,
        Some(Limits {
            context: None,
            output: Some(12)
        })
    );
    assert_eq!(only.tool_call, Some(true));
    assert_eq!(only.reasoning, Some(true));
    assert_eq!(only.reasoning_options, None);
    assert_eq!(only.cost, None);
    assert_eq!(models["empty"].limit, None);
    assert_eq!(models["empty"].reasoning, None);
}

#[test]
fn providers_share_by_catalog_and_providers_without_catalog_use_only_handwritten_values() {
    let dir = tempfile::tempdir().unwrap();
    cache(
        dir.path(),
        &json!({"openai": {"models": {"m": {"id": "m", "tool_call": false}}}}),
    );
    let registry = ProviderRegistry::parse(
        "providers.toml",
        r#"
        [providers.custom]
        protocol = "chat-completions"
        base_url = "https://example.com/v1"
        catalog = "openai"
        [providers.ollama.models.only]
        context = 456
    "#,
    )
    .unwrap();
    let metadata = Metadata::load(dir.path());
    let expected = metadata.merge(registry.get("openai").unwrap());
    assert_eq!(metadata.merge(registry.get("custom").unwrap()), expected);
    assert_eq!(metadata.merge(registry.get("chatgpt").unwrap()), expected);
    let local = metadata.merge(registry.get("ollama").unwrap());
    assert_eq!(local.len(), 1);
    assert_eq!(local["only"].limit.as_ref().unwrap().context, Some(456));
    assert_eq!(local["only"].tool_call, Some(true));
}

#[test]
fn embedded_snapshot_matches_builtin_catalogs_and_model_identity() {
    let registry = ProviderRegistry::builtins();
    let expected: BTreeSet<_> = registry
        .iter()
        .filter_map(|p| p.catalog.as_deref())
        .collect();
    let raw: BTreeMap<String, serde_json::Value> = serde_json::from_slice(SNAPSHOT).unwrap();
    assert_eq!(
        raw.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(snapshot_from_json(SNAPSHOT).unwrap(), SNAPSHOT);
    for (catalog, entry) in &BUILTIN_SNAPSHOT.0 {
        assert!(!entry.models.is_empty(), "{catalog}");
        for (id, model) in &entry.models {
            assert_eq!(*id, model.id, "{catalog}");
            assert!(!id.is_empty(), "{catalog}");
        }
    }
}

#[test]
fn input_modalities_parse_catalog_overlay_handwritten_and_surface_in_candidates() {
    use lattice_conversation::InputModality;

    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        directory.path(),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(
        directory.path().join("providers.toml"),
        r#"
[providers.local]
protocol = 'chat-completions'
base_url = 'http://localhost:1/v1'
auth = 'none'
catalog = 'modalities-catalog'

[providers.local.models.overridden]
input = ['text']

[providers.local.models.handwritten-only]
input = ['image', 'text', 'image', 'audio', 'video']
"#,
    )
    .unwrap();
    cache(
        directory.path(),
        &json!({
            "modalities-catalog": {
                "models": {
                    "missing-modalities": { "id": "missing-modalities" },
                    "missing-input": { "id": "missing-input", "modalities": {} },
                    "null-input": { "id": "null-input", "modalities": { "input": null } },
                    "mixed": {
                        "id": "mixed",
                        "modalities": {
                            "input": ["video", "pdf", "text", "video", "image", "unknown", "audio"]
                        }
                    },
                    "pdf-only": {
                        "id": "pdf-only",
                        "modalities": { "input": ["pdf"] }
                    },
                    "empty-array": {
                        "id": "empty-array",
                        "modalities": { "input": [] }
                    },
                    "overridden": {
                        "id": "overridden",
                        "modalities": { "input": ["text", "image", "audio"] }
                    }
                }
            }
        }),
    );

    let listed =
        crate::model_candidates(directory.path(), &list_query(Some("local"), false)).unwrap();
    let by_id: std::collections::BTreeMap<_, _> = listed
        .models
        .iter()
        .map(|candidate| (candidate.model.as_str(), candidate.input.clone()))
        .collect();

    assert_eq!(
        by_id["missing-modalities"], None,
        "缺少 modalities 时 input 应为 None"
    );
    assert_eq!(
        by_id["missing-input"], None,
        "缺少 input 时 input 应为 None"
    );
    assert_eq!(by_id["null-input"], None, "input 为 null 时应为 None");
    assert_eq!(
        by_id["mixed"],
        Some(vec![
            InputModality::Video,
            InputModality::Text,
            InputModality::Image,
            InputModality::Audio,
        ]),
        "混合目录值应只保留四个允许值并去重保序"
    );
    assert_eq!(
        by_id["pdf-only"],
        Some(vec![]),
        "仅含未知模态字符串时应返回 Some(vec![])"
    );
    assert_eq!(
        by_id["empty-array"],
        Some(vec![]),
        "空数组应返回 Some(vec![])"
    );
    assert_eq!(
        by_id["overridden"],
        Some(vec![InputModality::Text]),
        "手写 input 应整表覆盖目录输入模态"
    );
    assert_eq!(
        by_id["handwritten-only"],
        Some(vec![
            InputModality::Image,
            InputModality::Text,
            InputModality::Audio,
            InputModality::Video,
        ]),
        "仅在 providers.toml 声明的模型应生效手写 input 并去重保序"
    );

    for (target, expected) in [
        (
            "local/mixed",
            Some(vec![
                InputModality::Video,
                InputModality::Text,
                InputModality::Image,
                InputModality::Audio,
            ]),
        ),
        ("local/pdf-only", Some(vec![])),
        ("local/overridden", Some(vec![InputModality::Text])),
        (
            "local/handwritten-only",
            Some(vec![
                InputModality::Image,
                InputModality::Text,
                InputModality::Audio,
                InputModality::Video,
            ]),
        ),
        ("local/unlisted", None),
    ] {
        let queried = crate::model_candidates(directory.path(), &target_query(target)).unwrap();
        assert_eq!(queried.models.len(), 1);
        assert_eq!(
            queried.models[0].input, expected,
            "Target 查询 {target} 的 input 不匹配"
        );
    }
}

#[test]
fn google_vertex_catalog_filters_out_third_party_provider_models() {
    let source = json!({
        "google-vertex": {
            "id": "google-vertex",
            "npm": "@ai-sdk/google-vertex",
            "models": {
                "gemini-4-carbon": {
                    "id": "gemini-4-carbon",
                    "name": "Gemini 4 Carbon",
                    "limit": { "context": 1048576, "output": 65536 }
                },
                "gemini-explicit-google": {
                    "id": "gemini-explicit-google",
                    "provider": { "npm": "@ai-sdk/google-vertex" }
                },
                "claude-sonnet-4-6@default": {
                    "id": "claude-sonnet-4-6@default",
                    "provider": { "npm": "@ai-sdk/google-vertex/anthropic" }
                },
                "deepseek-ai/deepseek-v4.1-flash-maas": {
                    "id": "deepseek-ai/deepseek-v4.1-flash-maas",
                    "provider": { "npm": "@ai-sdk/openai-compatible" }
                },
                "mistral-medium-3": {
                    "id": "mistral-medium-3",
                    "provider": { "npm": "@ai-sdk/mistral" }
                }
            }
        }
    });
    let normalized = snapshot_from_json(&serde_json::to_vec(&source).unwrap()).unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&normalized).unwrap();
    let models = parsed["google-vertex"]["models"].as_object().unwrap();
    let keys: BTreeSet<_> = models.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from(["gemini-4-carbon", "gemini-explicit-google"]),
        "google-vertex 快照应仅保留 Google 官方模型并过滤第三方 provider 模型"
    );
    assert_eq!(
        snapshot_from_json(&normalized).unwrap(),
        normalized,
        "过滤后的 google-vertex 快照再次规范化应保持幂等"
    );
}

fn mark_cache_stable(dir: &Path) {
    let path = dir.join("cache/models.json");
    let stable_time = SystemTime::now() - Duration::from_secs(10);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stable_time)
        .unwrap();
}

#[test]
fn stable_cache_is_parsed_once_and_reused_as_shared_arc() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("cache")).unwrap();
    std::fs::write(dir.path().join("cache/models.json"), BUILTIN_SNAPSHOT_BYTES).unwrap();
    mark_cache_stable(dir.path());

    let first = Metadata::load(dir.path());
    assert_eq!(
        test_hooks::cache_parse_count(dir.path()),
        1,
        "稳定缓存文件首次加载应解析一次"
    );
    for _ in 0..10 {
        let next = Metadata::load(dir.path());
        assert!(
            Arc::ptr_eq(&first.catalog, &next.catalog),
            "未变更的稳定缓存应复用同一个 Arc<Catalog>"
        );
    }
    assert_eq!(
        test_hooks::cache_parse_count(dir.path()),
        1,
        "重复加载未变更的 cache/models.json 不得再次解析 JSON"
    );
}

#[test]
fn missing_unreadable_or_invalid_cache_shares_builtin_snapshot_without_cloning() {
    let dir = tempfile::tempdir().unwrap();

    // 1. 文件不存在
    test_hooks::reset_model_clone_count();
    let missing = Metadata::load(dir.path());
    assert!(
        Arc::ptr_eq(&missing.catalog, &BUILTIN_SNAPSHOT),
        "缺少 cache/models.json 时应直接共享 BUILTIN_SNAPSHOT"
    );
    assert_eq!(
        test_hooks::model_clone_count(),
        0,
        "回落 BUILTIN_SNAPSHOT 时不得克隆全部内置模型"
    );

    // 2. 路径是目录（不可读作文件）
    std::fs::create_dir_all(dir.path().join("cache/models.json")).unwrap();
    test_hooks::reset_model_clone_count();
    let unreadable = Metadata::load(dir.path());
    assert!(
        Arc::ptr_eq(&unreadable.catalog, &BUILTIN_SNAPSHOT),
        "cache/models.json 为目录时应直接共享 BUILTIN_SNAPSHOT"
    );
    assert_eq!(
        test_hooks::model_clone_count(),
        0,
        "不可读回落时不得克隆内置模型"
    );
    std::fs::remove_dir(dir.path().join("cache/models.json")).unwrap();

    // 3. 无效 JSON（稳定 mtime 下只尝试解析一次，后续命中共享回落结果）
    std::fs::write(dir.path().join("cache/models.json"), "{invalid json").unwrap();
    mark_cache_stable(dir.path());
    test_hooks::reset_model_clone_count();
    let invalid_first = Metadata::load(dir.path());
    let invalid_second = Metadata::load(dir.path());
    assert!(
        Arc::ptr_eq(&invalid_first.catalog, &BUILTIN_SNAPSHOT)
            && Arc::ptr_eq(&invalid_second.catalog, &BUILTIN_SNAPSHOT),
        "无效 JSON 应回落共享 BUILTIN_SNAPSHOT"
    );
    assert_eq!(
        test_hooks::model_clone_count(),
        0,
        "无效 JSON 回落时不得克隆内置模型"
    );
    assert_eq!(
        test_hooks::cache_parse_count(dir.path()),
        1,
        "稳定 mtime 的无效 JSON 缓存不应重复触发解析"
    );
}

#[test]
fn single_model_lookup_matches_merge_without_cloning_sibling_models() {
    let dir = tempfile::tempdir().unwrap();
    let metadata = Metadata::load(dir.path());
    let builtin_openai = ProviderRegistry::builtins().get("openai").unwrap().clone();
    let openai_ids: Vec<String> = metadata.merge(&builtin_openai).into_keys().collect();
    assert!(
        openai_ids.len() > 10,
        "内置 openai 目录应包含足够多的同级模型以验证不发生全量克隆"
    );
    let catalog_only_id = &openai_ids[0];
    let overridden_id = &openai_ids[1];

    let registry = ProviderRegistry::parse(
        "providers.toml",
        &format!(
            r#"
[providers.openai.models."{overridden_id}"]
context = 777777
tools = false
cost = {{ input = 12.5 }}

[providers.openai.models.handwritten-only]
output = 4096
reasoning = true
"#
        ),
    )
    .unwrap();
    let provider = registry.get("openai").unwrap();

    // 对照：全量 merge 会克隆整个 openai 目录的模型。
    test_hooks::reset_model_clone_count();
    let merged = metadata.merge(provider);
    let merge_clones = test_hooks::model_clone_count();
    assert!(
        merge_clones >= openai_ids.len(),
        "全量 merge 应克隆全部同级模型，实际克隆 {merge_clones} 次"
    );

    // 1. 仅存在于 catalog 的模型：最多克隆目标模型 1 次。
    test_hooks::reset_model_clone_count();
    let catalog_only = metadata.model(provider, catalog_only_id);
    assert_eq!(
        test_hooks::model_clone_count(),
        1,
        "单模型查询 catalog 模型时不得克隆同级模型"
    );
    assert_eq!(
        catalog_only.as_ref(),
        merged.get(catalog_only_id),
        "单模型查询结果应与全量 merge 完全一致"
    );

    // 2. catalog + 手写覆盖模型：最多克隆目标模型 1 次。
    test_hooks::reset_model_clone_count();
    let overridden = metadata.model(provider, overridden_id);
    assert_eq!(
        test_hooks::model_clone_count(),
        1,
        "单模型查询叠加手写覆盖时不得克隆同级模型"
    );
    assert_eq!(
        overridden.as_ref(),
        merged.get(overridden_id),
        "叠加手写配置后的单模型查询结果应与全量 merge 完全一致"
    );
    assert_eq!(
        overridden.as_ref().unwrap().tool_call,
        Some(false),
        "手写 tools = false 应生效"
    );

    // 3. 仅手写模型：0 次模型克隆，默认 tool_call = true。
    test_hooks::reset_model_clone_count();
    let handwritten_only = metadata.model(provider, "handwritten-only");
    assert_eq!(
        test_hooks::model_clone_count(),
        0,
        "仅手写模型查询不应克隆任何目录模型"
    );
    assert_eq!(
        handwritten_only.as_ref(),
        merged.get("handwritten-only"),
        "仅手写模型的单模型查询结果应与全量 merge 完全一致"
    );
    assert_eq!(
        handwritten_only.as_ref().unwrap().tool_call,
        Some(true),
        "未显式设置 tools 时默认 tool_call 应为 true"
    );

    // 4. 未知模型：返回 None 且 0 次克隆。
    test_hooks::reset_model_clone_count();
    assert_eq!(
        metadata.model(provider, "does-not-exist"),
        None,
        "不存在的模型应返回 None"
    );
    assert_eq!(
        test_hooks::model_clone_count(),
        0,
        "未知模型查询不得克隆任何模型"
    );
}

#[test]
fn equal_length_in_place_overwrite_takes_effect_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::parse(
        "providers.toml",
        "[providers.custom]\nprotocol = 'chat-completions'\nbase_url = 'http://localhost:1/v1'\nauth = 'none'\ncatalog = 'live'\n",
    )
    .unwrap();
    let provider = registry.get("custom").unwrap();
    std::fs::create_dir_all(dir.path().join("cache")).unwrap();
    let path = dir.path().join("cache/models.json");

    let v1 = br#"{"live":{"models":{"m":{"id":"m","limit":{"output":11111}}}}}"#;
    let v2 = br#"{"live":{"models":{"m":{"id":"m","limit":{"output":22222}}}}}"#;
    let v3 = br#"{"live":{"models":{"m":{"id":"m","limit":{"output":33333}}}}}"#;
    assert_eq!(v1.len(), v2.len(), "测试夹具需为严格等长内容");
    assert_eq!(v2.len(), v3.len(), "测试夹具需为严格等长内容");

    // 首次写入并标记为稳定，确认命中缓存。
    std::fs::write(&path, v1).unwrap();
    mark_cache_stable(dir.path());
    let first = Metadata::load(dir.path()).model(provider, "m").unwrap();
    assert_eq!(first.limit.unwrap().output, Some(11111));
    assert_eq!(test_hooks::cache_parse_count(dir.path()), 1);

    // 从稳定状态执行等长原地覆盖：下一次查询必须立即看到新值。
    std::fs::write(&path, v2).unwrap();
    let second = Metadata::load(dir.path()).model(provider, "m").unwrap();
    assert_eq!(
        second.limit.unwrap().output,
        Some(22222),
        "稳定缓存后等长原地覆盖应立即生效"
    );

    // 紧接着在近期修改窗口内再次等长原地覆盖：racy-mtime 保护应确保立即可见。
    std::fs::write(&path, v3).unwrap();
    let third = Metadata::load(dir.path()).model(provider, "m").unwrap();
    assert_eq!(
        third.limit.unwrap().output,
        Some(33333),
        "近期修改窗口内连续等长原地覆盖也应立即生效"
    );
}
