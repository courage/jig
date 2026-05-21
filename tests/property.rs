//! Property-based tests using proptest.
//!
//! These tests verify properties that should hold for *all* inputs, not just
//! hand-picked examples. proptest automatically finds counterexamples and
//! shrinks them to minimal failing cases.
//!
//! Note: hegeltest was evaluated but its native backend doesn't support string
//! generators yet, and its Python backend doesn't work on NixOS. proptest is
//! the mature, zero-dependency alternative recommended by both reviewers.

use proptest::prelude::*;

// ============================================================================
// parse_repo_flag: roundtrip property
// ============================================================================

/// Strategy for generating valid source strings.
/// Sources can contain colons (e.g., URLs with ports) but must not end with
/// `:rw` or `:ro` to avoid ambiguity with the mode delimiter.
fn source_strategy() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9/_.:@-]{1,50}".prop_filter("source must not end with mode", |s| {
        !s.ends_with(":rw") && !s.ends_with(":ro")
    })
}

/// Strategy for explicit repo names (no colons, not "rw"/"ro").
fn name_strategy() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9_-]{1,20}".prop_filter("name must not be a mode", |s| s != "rw" && s != "ro")
}

proptest! {
    /// Construct a valid repo spec from known components, parse it, and verify
    /// the fields match. This is the "there and back again" pattern (MacIver).
    #[test]
    fn parse_repo_flag_roundtrip(
        source in source_strategy(),
        writable in any::<bool>(),
        use_name in any::<bool>(),
        name in name_strategy(),
    ) {
        use jig::types::parse_repo_flag;

        let mode = if writable { "rw" } else { "ro" };

        let spec = if use_name {
            format!("{source}:{mode}:{name}")
        } else {
            format!("{source}:{mode}")
        };

        let flag = parse_repo_flag(&spec).unwrap();
        prop_assert_eq!(&flag.source, &source);
        prop_assert_eq!(flag.writable, writable);
        if use_name {
            prop_assert_eq!(flag.explicit_name.as_deref(), Some(name.as_str()));
        } else {
            prop_assert!(flag.explicit_name.is_none());
        }
    }

    /// Strings without a valid mode delimiter should be rejected.
    #[test]
    fn parse_repo_flag_rejects_no_mode(
        s in "[a-zA-Z0-9/_. -]{1,50}"
            .prop_filter("must not contain mode segment", |s| {
                !s.ends_with(":rw") && !s.ends_with(":ro")
                && !s.contains(":rw:") && !s.contains(":ro:")
            }),
    ) {
        use jig::types::parse_repo_flag;
        prop_assert!(parse_repo_flag(&s).is_err());
    }

    // ========================================================================
    // derive_repo_name: never returns empty string
    // ========================================================================

    #[test]
    fn derive_repo_name_never_empty(input in ".*") {
        use jig::types::derive_repo_name;
        let result = derive_repo_name(&input);
        prop_assert!(!result.is_empty());
    }

    #[test]
    fn derive_repo_name_strips_git_suffix(input in ".*") {
        use jig::types::derive_repo_name;
        let result = derive_repo_name(&input);
        prop_assert!(
            !result.ends_with(".git"),
            "derive_repo_name({input:?}) returned {result:?}"
        );
    }

    /// The result must be safe as a path component — joining it onto a parent
    /// directory must always create a child, never resolve to the parent itself
    /// or escape upward.  This catches "." and ".." which cause the bug where
    /// repo files get dumped directly into repos/writable/.
    #[test]
    fn derive_repo_name_is_valid_dir_component(
        input in prop_oneof![
            // Edge cases that are likely to cause path-traversal issues
            Just(".".to_string()),
            Just("..".to_string()),
            Just("./".to_string()),
            Just("../".to_string()),
            Just("./.".to_string()),
            Just("../..".to_string()),
            Just("/".to_string()),
            Just("///".to_string()),
            Just(".git".to_string()),
            Just("".to_string()),
            // Random inputs to look for other violations
            ".*",
        ],
    ) {
        use jig::types::derive_repo_name;
        let result = derive_repo_name(&input);

        prop_assert!(
            result != "." && result != "..",
            "derive_repo_name({input:?}) returned {result:?} which is not a valid directory component"
        );

        // Joining onto a parent must produce a child, not the parent itself
        let parent = std::path::Path::new("/tmp/repos/writable");
        let joined = parent.join(&result);
        prop_assert!(
            joined != parent.to_path_buf(),
            "derive_repo_name({input:?}) returned {result:?} which resolves to the parent dir"
        );
    }

    /// When the source is a path with real basename segments, the name should
    /// match the last segment (modulo .git stripping).
    #[test]
    fn derive_repo_name_uses_basename(
        prefix in "(|/[a-z]{1,10}){0,3}",
        basename in "[a-zA-Z][a-zA-Z0-9_-]{0,19}",
        git_suffix in prop::bool::ANY,
        trailing_slashes in "[/]{0,3}",
    ) {
        use jig::types::derive_repo_name;

        let source = format!(
            "{prefix}/{basename}{git}{trailing_slashes}",
            git = if git_suffix { ".git" } else { "" },
        );

        let result = derive_repo_name(&source);
        prop_assert!(
            result == basename,
            "derive_repo_name({:?}) should return {:?}, got {:?}", source, basename, result
        );
    }

    // ========================================================================
    // JigMeta TOML roundtrip
    // ========================================================================

    #[test]
    fn jig_meta_toml_roundtrip(
        name in "[a-zA-Z][a-zA-Z0-9_-]{0,29}",
        has_desc in any::<bool>(),
        desc in "[a-zA-Z0-9 _-]{0,50}",
        is_active in any::<bool>(),
        num_repos in 0..5usize,
        repo_names in prop::collection::vec("[a-zA-Z][a-zA-Z0-9-]{0,19}", 0..5),
        repo_sources in prop::collection::vec("[a-zA-Z0-9/._:-]{1,40}", 0..5),
        repo_writable in prop::collection::vec(any::<bool>(), 0..5),
    ) {
        use jig::types::{JigInfo, JigMeta, JigState, RepoSpec, CURRENT_SCHEMA};
        use chrono::Utc;

        let state = if is_active {
            JigState::Active
        } else {
            JigState::Shelved
        };

        let repos: Vec<RepoSpec> = (0..num_repos)
            .filter_map(|i| {
                Some(RepoSpec {
                    name: repo_names.get(i)?.clone(),
                    source: repo_sources.get(i)?.clone(),
                    writable: *repo_writable.get(i)?,
                })
            })
            .collect();

        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: name.clone(),
                description: if has_desc { Some(desc.clone()) } else { None },
                state,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: repos.clone(),
        };

        let serialized = toml::to_string(&meta).unwrap();
        let deserialized: JigMeta = toml::from_str(&serialized).unwrap();

        prop_assert_eq!(deserialized.schema, meta.schema);
        prop_assert_eq!(&deserialized.jig.name, &name);
        prop_assert_eq!(deserialized.jig.state, state);
        prop_assert_eq!(deserialized.repos.len(), repos.len());
        for (orig, deser) in repos.iter().zip(deserialized.repos.iter()) {
            prop_assert_eq!(&orig.name, &deser.name);
            prop_assert_eq!(&orig.source, &deser.source);
            prop_assert_eq!(orig.writable, deser.writable);
        }
    }

    // ========================================================================
    // IntentLog TOML roundtrip
    // ========================================================================

    #[test]
    fn intent_log_toml_roundtrip(
        jig_name in "[a-zA-Z][a-zA-Z0-9_-]{0,19}",
        vm_name in "[a-zA-Z][a-zA-Z0-9_-]{0,19}",
        variant in 0..4u32,
        pid in 1..100000u32,
        attach_phase_sym in any::<bool>(),
    ) {
        use jig::intent::{AttachPhase, DetachPhase, IntentLog, Operation};
        use chrono::Utc;

        let operation = match variant {
            0 => Operation::Create { jig: jig_name.clone() },
            1 => Operation::Destroy { jig: jig_name.clone() },
            2 => Operation::Attach {
                jig: jig_name.clone(),
                vm: vm_name.clone(),
                phase: if attach_phase_sym {
                    AttachPhase::SymlinkUpdated
                } else {
                    AttachPhase::VmStarted
                },
            },
            _ => Operation::Detach {
                jig: jig_name.clone(),
                vm: vm_name.clone(),
                phase: DetachPhase::VmStopped,
            },
        };

        let intent = IntentLog {
            operation,
            started: Utc::now(),
            pid,
        };

        let serialized = toml::to_string(&intent).unwrap();
        let deserialized: IntentLog = toml::from_str(&serialized).unwrap();

        prop_assert_eq!(deserialized.pid, intent.pid);
        // Check operation type survived roundtrip
        match (&intent.operation, &deserialized.operation) {
            (
                jig::intent::Operation::Create { jig: a },
                jig::intent::Operation::Create { jig: b },
            ) => prop_assert_eq!(a, b),
            (
                jig::intent::Operation::Destroy { jig: a },
                jig::intent::Operation::Destroy { jig: b },
            ) => prop_assert_eq!(a, b),
            (
                jig::intent::Operation::Attach { jig: ab, vm: av, .. },
                jig::intent::Operation::Attach { jig: bb, vm: bv, .. },
            ) => {
                prop_assert_eq!(ab, bb);
                prop_assert_eq!(av, bv);
            }
            (
                jig::intent::Operation::Detach { jig: ab, vm: av, .. },
                jig::intent::Operation::Detach { jig: bb, vm: bv, .. },
            ) => {
                prop_assert_eq!(ab, bb);
                prop_assert_eq!(av, bv);
            }
            _ => prop_assert!(false, "operation type mismatch after roundtrip"),
        }
    }

    // ========================================================================
    // Config resolution: flags always win
    // ========================================================================

    #[test]
    fn config_flag_always_wins(
        flag_root in "/[a-zA-Z0-9/_-]{1,30}",
        env_root in "/[a-zA-Z0-9/_-]{1,30}",
    ) {
        use jig::config::{ConfigEnv, resolve_config_with_env};

        let env = ConfigEnv {
            jig_root: Some(env_root),
            jig_mount_dir: None,
            home: Some("/home/test".to_string()),
        };

        let config = resolve_config_with_env(Some(&flag_root), None, &env).unwrap();
        prop_assert_eq!(
            config.root,
            std::path::PathBuf::from(&flag_root),
            "flag should override env"
        );
    }

    // ========================================================================
    // scan_vm_attachments: only returns jig names from valid targets
    // ========================================================================

    #[test]
    fn scan_vm_attachments_only_returns_valid_targets(
        target_kind in prop_oneof![
            // Valid: absolute path inside data/
            Just("valid"),
            // Invalid: absolute path outside data/
            Just("outside"),
            // Invalid: relative path
            Just("relative"),
        ],
        jig_name in "[a-zA-Z][a-zA-Z0-9_-]{0,9}",
        vm_name in "[a-zA-Z][a-zA-Z0-9_-]{0,9}",
    ) {
        use jig::commands::helpers::scan_vm_attachments;
        use jig::config::Config;

        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(&mount).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
        };

        let target = match &*target_kind {
            "valid" => {
                let t = root.join("data").join(&jig_name);
                std::fs::create_dir_all(&t).unwrap();
                t
            }
            "outside" => std::path::PathBuf::from("/tmp/not-jig-data").join(&jig_name),
            "relative" => std::path::PathBuf::from("../data").join(&jig_name),
            _ => unreachable!(),
        };

        let link = mount.join(&vm_name);
        // Symlink may fail if names collide; just skip in that case
        if std::os::unix::fs::symlink(&target, &link).is_err() {
            return Ok(());
        }

        let map = scan_vm_attachments(&config).unwrap();

        if target_kind == "valid" {
            prop_assert!(
                map.get(&jig_name).is_some(),
                "valid target should be included"
            );
        } else {
            prop_assert!(
                map.is_empty(),
                "invalid target {:?} should not appear in results, got {:?}",
                target, map
            );
        }
    }

    /// Absolute paths should pass through tilde expansion unchanged.
    #[test]
    fn absolute_path_unmodified(
        abs_path in "/[a-zA-Z0-9/_-]{0,30}",
        home in "/home/[a-zA-Z]{1,10}",
    ) {
        use jig::config::{ConfigEnv, resolve_config_with_env};

        let env = ConfigEnv {
            jig_root: None,
            jig_mount_dir: None,
            home: Some(home),
        };

        let config = resolve_config_with_env(Some(&abs_path), None, &env).unwrap();
        prop_assert_eq!(
            config.root,
            std::path::PathBuf::from(&abs_path),
        );
    }
}
