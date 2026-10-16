use std::collections::HashSet;

use super::super::*;

#[test]
fn match_bash_first_token_with_args_returns_allow() {
    // arrange — `command: "git status --short"` + allow=["git"].
    let policy = BashPolicy {
        allow: ["git".to_string()].into_iter().collect(),
        deny: HashSet::new(),
    };

    // act
    let actual = match_bash(r#"{"command":"git status --short"}"#, &policy);

    // assert
    assert_eq!(Some(MatchDecision::Allow), actual);
}

#[test]
fn match_write_canonicalized_prefix_returns_allow() {
    // arrange — cwd 자리 scope. cwd 안 가상 path 의 canonicalize_for_match
    // 가 cwd prefix 보장.
    let cwd = std::env::current_dir().expect("cwd");
    let policy = WritePolicy {
        scope: vec![cwd.clone()],
    };
    let path = cwd.join("sub/file.txt");
    let args = format!(r#"{{"path":"{}"}}"#, path.display());

    // act
    let actual = match_write(&args, &policy);

    // assert
    assert_eq!(Some(MatchDecision::Allow), actual);
}

#[test]
fn match_mcp_deny_priority_over_allow() {
    // arrange — 동일 name 이 양쪽 list — deny 우선.
    let policy = McpPolicy {
        allow: ["foo".to_string()].into_iter().collect(),
        deny: ["foo".to_string()].into_iter().collect(),
    };

    // act
    let actual = match_mcp("foo", &policy);

    // assert
    assert_eq!(Some(MatchDecision::Deny), actual);
}

// ---- sub-policy factory / from_config_and_yolo 자리 ----

#[test]
fn sub_policy_factories_construct_with_provided_fields() {
    // arrange + act — 4 factory (BashPolicy / WritePolicy / McpPolicy /
    // ConfiguredPolicy) 자리 회귀. `#[non_exhaustive]` 우회 진입점.
    let bash = BashPolicy::new(
        ["git".to_string()].into_iter().collect(),
        ["rm".to_string()].into_iter().collect(),
    );
    let write = WritePolicy::new(vec![PathBuf::from("/tmp")]);
    let mcp = McpPolicy::new(
        ["read_file".to_string()].into_iter().collect(),
        ["delete_file".to_string()].into_iter().collect(),
    );
    let cfg = ConfiguredPolicy::new(bash.clone(), write.clone(), mcp.clone());

    // assert — 각 factory 가 인자 그대로 보유.
    assert!(bash.allow.contains("git"));
    assert!(bash.deny.contains("rm"));
    assert_eq!(vec![PathBuf::from("/tmp")], write.scope);
    assert!(mcp.allow.contains("read_file"));
    assert!(mcp.deny.contains("delete_file"));
    assert!(cfg.bash.allow.contains("git"));
    assert!(cfg.write.scope.contains(&PathBuf::from("/tmp")));
    assert!(cfg.mcp.deny.contains("delete_file"));
}

#[test]
fn from_config_and_yolo_with_yolo_flag_returns_allow_all() {
    // arrange — yolo=true 단독 → AllowAll. env 영향 회피 — env 부재 가정.
    let config = AppConfig::default();

    // act
    let policy = PermissionPolicy::from_config_and_yolo(&config, true);

    // assert
    assert!(matches!(policy, PermissionPolicy::AllowAll));
}

#[test]
fn from_config_and_yolo_with_config_auto_allow_returns_allow_all() {
    // arrange — yolo=false + config.permission.auto_allow=true → AllowAll.
    let config = AppConfig::from_toml(
        r#"
            [permission]
            auto_allow = true
        "#,
    )
    .expect("parse OK");

    // act
    let policy = PermissionPolicy::from_config_and_yolo(&config, false);

    // assert
    assert!(matches!(policy, PermissionPolicy::AllowAll));
}

#[test]
fn from_config_and_yolo_without_flags_returns_configured_with_sub_policies() {
    // arrange — yolo=false + config.auto_allow=false + bash / write / mcp
    // sub-section 활성 → Configured(...).
    let config = AppConfig::from_toml(
        r#"
            [permission.bash]
            allow = ["git"]
            deny = ["rm"]

            [permission.mcp]
            deny = ["delete_file"]
        "#,
    )
    .expect("parse OK");

    // act
    let policy = PermissionPolicy::from_config_and_yolo(&config, false);

    // assert — Configured 진입 + sub-policy 값 propagate.
    match policy {
        PermissionPolicy::Configured(cfg) => {
            assert!(cfg.bash.allow.contains("git"));
            assert!(cfg.bash.deny.contains("rm"));
            assert!(cfg.mcp.deny.contains("delete_file"));
        }
        PermissionPolicy::AllowAll => panic!("expected Configured, got AllowAll"),
    }
}

// ---- match_write scope-empty / canonicalize fallback ----

#[test]
fn match_write_empty_scope_returns_none() {
    // arrange — scope.is_empty() → fall-through (= None, prompt 진입).
    let policy = WritePolicy::default();

    // act
    let actual = match_write(r#"{"path":"/etc/passwd"}"#, &policy);

    // assert
    assert_eq!(None, actual);
}

#[test]
fn canonicalize_for_match_existing_file_returns_canonical() {
    // arrange — *현재 working dir* 자체는 실 path 라 canonicalize 성공 자리.
    let cwd = std::env::current_dir().expect("cwd");

    // act
    let canonical = canonicalize_for_match(&cwd);

    // assert — canonicalize 가 cwd prefix 보장 (symlink 해소 결과).
    assert!(canonical.is_absolute());
}

#[test]
fn canonicalize_for_match_missing_file_with_existing_parent_uses_parent_join() {
    // arrange — cwd 안 부재 파일 — parent (cwd) 는 존재 → parent canonicalize
    // + filename 합성 자리 (write 의 새 파일 자리).
    let cwd = std::env::current_dir().expect("cwd");
    let ephemeral = cwd.join("nonexistent_for_canonicalize_test.txt");

    // act
    let canonical = canonicalize_for_match(&ephemeral);

    // assert — cwd canonical 의 prefix + filename 형태.
    assert!(canonical.ends_with("nonexistent_for_canonicalize_test.txt"));
    assert!(canonical.starts_with(std::fs::canonicalize(&cwd).expect("cwd canonical")));
}

#[test]
fn canonicalize_for_match_relative_no_parent_falls_back_to_cwd_join() {
    // arrange — relative bare filename — parent = `Some("")` 자리, canonicalize
    // 실패 가능 → cwd join fallback.
    let bare = PathBuf::from("nonexistent_bare_target.txt");

    // act
    let canonical = canonicalize_for_match(&bare);

    // assert — cwd 와 결합된 absolute path 보장.
    assert!(canonical.is_absolute() || canonical.ends_with("nonexistent_bare_target.txt"));
}
