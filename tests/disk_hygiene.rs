#[cfg(unix)]
mod unix {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use acari::application::cleaner::CleanMode;
    use acari::domain::{CleanTarget, TargetOrigin};
    use acari::infrastructure::cleaner::{FailureDetails, clean_target_detailed};

    #[test]
    fn blocked_guide_does_not_block_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let fifo = temp.path().join("report.json");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let error =
            acari::infrastructure::state::try_read_json_at::<serde_json::Value>(&fifo).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        for index in 0..1024 {
            fs::create_dir(temp.path().join(index.to_string())).unwrap();
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_acari"))
            .arg("mcp")
            .env("HOME", temp.path())
            .env("ACARI_DATA_HOME", temp.path())
            .env("TMPDIR", temp.path())
            // Test-only hook: the scan waits for the cancellation below, so
            // the test never races a scan that finishes before the cancel.
            .env("ACARI_TEST_PAUSE_SCAN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        writeln!(input, r#"{{"id":1,"method":"tools/call","params":{{"name":"disk_guide","arguments":{{"refresh":true}}}}}}"#).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for _ in 0..4 {
                let mut line = String::new();
                output.read_line(&mut line).unwrap();
                tx.send(serde_json::from_str::<serde_json::Value>(&line).unwrap())
                    .unwrap();
            }
        });
        let start = Instant::now();
        for (id, name) in [(2, "list_targets"), (3, "cleanup_history")] {
            writeln!(
                input,
                "{}",
                serde_json::json!({"id":id,"method":"tools/call","params":{"name":name}})
            )
            .unwrap();
            let response = rx
                .recv_timeout(Duration::from_secs(1).saturating_sub(start.elapsed()))
                .unwrap();
            assert_eq!(response["id"], id);
        }
        writeln!(input, r#"{{"method":"notifications/cancelled","params":{{"requestId":1,"reason":"client cancelled refresh"}}}}"#).unwrap();
        writeln!(input, r#"{{"id":4,"method":"ping"}}"#).unwrap();
        let mut replies = (0..2)
            .map(|_| rx.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect::<Vec<_>>();
        replies.sort_by_key(|reply| reply["id"].as_u64());
        assert_eq!(replies[1]["id"], 4);
        let response = &replies[0];
        assert_eq!(response["id"], 1);
        assert_eq!(response["result"]["isError"], true);
        assert!(response.to_string().contains("scan cancelled"));
        use std::os::unix::fs::FileTypeExt;
        assert!(
            fifo.metadata().unwrap().file_type().is_fifo(),
            "cancelled scan must not replace the saved report"
        );
        drop(input);
        reader.join().unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn automation_guards_goal_and_reporting() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let cache = home.join(".npm");
        fs::create_dir(&cache).unwrap();
        let file = cache.join("cached");
        fs::write(&file, b"12345").unwrap();
        let log = home.join("forbidden");
        for (tool, script) in [
            ("sudo", "#!/bin/sh\ntouch \"$FORBIDDEN\"\nexit 1"),
            ("lsof", "#!/bin/sh\nexit 1"),
        ] {
            let path = home.join(tool);
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |args: &[&str], expected| {
            let out = Command::new(env!("CARGO_BIN_EXE_acari"))
                .env("HOME", &home)
                .env("FORBIDDEN", &log)
                .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
                .env("ACARI_CONFIG_HOME", &home)
                .env("ACARI_DATA_HOME", &home)
                .current_dir(&home)
                .args(args)
                .arg("--json")
                .output()
                .unwrap();
            assert_eq!(
                out.status.code(),
                Some(expected),
                "{:?}",
                String::from_utf8_lossy(&out.stderr)
            );
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(v["schema_version"], 1);
            v
        };
        run(
            &["ensure", "--free", "1", "--targets", "NPM Cache", "--apply"],
            0,
        );
        run(
            &[
                "clean",
                "--targets",
                "NPM Cache",
                "--apply",
                "--lock",
                "test.lock",
                "--hold-lock",
                "--guard-cmd",
                "exit 1",
            ],
            3,
        );
        assert!(!home.join("test.lock").exists());
        fs::write(home.join("busy"), b"").unwrap();
        run(
            &[
                "clean",
                "--targets",
                "NPM Cache",
                "--apply",
                "--lock",
                "busy",
            ],
            3,
        );
        let dry = run(&["clean", "--targets", "NPM Cache"], 0);
        assert!(dry["targets"][0]["removed_logical_bytes"].is_null());
        assert_eq!(dry["targets"][0]["freed"], 0);
        assert_eq!(dry["targets"][0]["estimated_bytes"], 5);
        assert!(file.exists());
        let v = run(
            &[
                "ensure",
                "--free",
                "18446744073709551615",
                "--targets",
                "NPM Cache",
                "--apply",
            ],
            2,
        );
        assert!(v["missing_bytes"].as_u64().unwrap() > 0);
        assert_eq!(v["targets"][0]["freed"], 5);
        assert_eq!(v["targets"][0]["removed_logical_bytes"], 5);
        assert!(
            v["targets"][0]["volume_free_change_bytes"].is_i64(),
            "ensure measures the home volume after each target: {v}"
        );
        assert!(!file.exists());
        #[cfg(target_os = "linux")]
        assert_eq!(
            run(&["clean", "--targets", "Journalctl Vacuum", "--apply"], 0)["requires_admin"][0]["target"],
            "Journalctl Vacuum"
        );
        assert!(!log.exists());
    }

    #[test]
    fn open_cache_is_protected_until_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = fs::File::create(dir.path().join("in-use")).unwrap();
        let target = CleanTarget {
            path: dir.path().to_string_lossy().into_owned().into(),
            ..CleanTarget::default()
        };
        let clean =
            || acari::infrastructure::cleaner::clean_target(&target, 0, 1, CleanMode::Execute);
        assert_ne!(clean().errors, 0);
        assert!(dir.path().join("in-use").exists());
        drop(file);
        assert_eq!(clean().errors, 0);
        assert!(!dir.path().join("in-use").exists());
    }

    #[test]
    fn maintenance_uses_owner_commands_and_protects_active_runtimes() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls");
        let runtime = "deadbeef-0101-0202-0303-0123456789ab";
        let shim = r#"#!/bin/sh
printf '%s: %s\n' "${0##*/}" "$*" >> "$CALL_LOG"
case "$*" in
  "simctl list devices -j") printf '%s\n' '{"devices":{"ios-18":[{"udid":"live","state":"Booted","isAvailable":true},{"udid":"off","state":"Shutdown","isAvailable":true}]}}';;
  "simctl runtime list -j") printf '%s\n' '{"deadbeef-0101-0202-0303-0123456789ab":{"runtimeIdentifier":"ios-18","state":"Ready","platformIdentifier":"ios","version":"18.0"},"aaaaaaaa-0101-0202-0303-0123456789ab":{"runtimeIdentifier":"ios-20","state":"Ready","platformIdentifier":"ios","version":"20.0","lastUsedAt":"2020-01-01T00:00:00Z"}}';;
  "store path") echo "$HOME/store";;
esac
"#;
        for tool in ["docker", "pnpm", "xcrun"] {
            let path = dir.path().join(tool);
            fs::write(&path, shim).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_acari"))
                .arg("maintain")
                .args(args)
                .env("CALL_LOG", &log)
                .env("HOME", dir.path())
                .env("PATH", dir.path())
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(run(&["pnpm-store"]));
        assert!(run(&["docker-images"]));
        assert!(!run(&["simulator-device", "live", "--apply"]));
        assert!(!run(&["simulator-runtime", runtime, "--apply"]));
        assert!(!run(&[
            "simulator-runtime",
            "aaaaaaaa-0101-0202-0303-0123456789ab",
            "--apply"
        ]));
        let preview = fs::read_to_string(&log).unwrap();
        assert!(!preview.contains("prune") && !preview.contains("delete"));
        assert!(run(&["pnpm-store", "--apply"]));
        assert!(run(&["docker-images", "--apply"]));
        assert!(run(&["simulator-device", "off", "--apply"]));
        let executed = fs::read_to_string(log).unwrap();
        assert!(
            executed
                .lines()
                .any(|line| line == "docker: image prune --force")
        );
        assert!(executed.contains("pnpm: store prune"));
        assert!(executed.contains("xcrun: simctl delete off"));
        assert!(!executed.contains("volume"));
    }

    #[test]
    fn denied_directory_is_reported_with_a_coverage_warning() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let denied = dir.path().join("protected");
        fs::create_dir(&denied).unwrap();
        fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_acari"))
            .args(["guide", "--json"])
            .arg(dir.path())
            .env("ACARI_CONFIG_HOME", dir.path())
            .env("ACARI_DATA_HOME", dir.path())
            .output()
            .unwrap();
        fs::set_permissions(&denied, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(output.status.success());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(report["scan_errors"].as_u64().unwrap() > 0);
        assert!(
            report["denied_paths"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(denied.canonicalize().unwrap()))
        );
        assert!(report["outside_roots"].is_number());
        assert!(!report["next_steps"].as_array().unwrap().is_empty());
    }

    #[test]
    fn skill_install_previews_then_installs_and_preserves_user_edits() {
        let dir = tempfile::tempdir().unwrap();
        let install = |apply| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_acari"));
            cmd.current_dir(dir.path())
                .args(["skill", "install", "--project"]);
            if apply {
                cmd.arg("--apply");
            }
            cmd.output().unwrap().status
        };
        assert!(install(false).success());
        let path = dir.path().join(".agents/skills/disk-hygiene/SKILL.md");
        assert!(!path.exists());
        assert!(install(true).success());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            include_str!("../skills/disk-hygiene/SKILL.md")
        );
        assert!(install(true).success());
        fs::write(&path, "custom").unwrap();
        assert!(!install(true).success());
        assert_eq!(fs::read_to_string(path).unwrap(), "custom");
    }

    #[test]
    fn go_module_cache_read_only() {
        go_cache_fixture(false);
    }

    #[test]
    fn go_module_cache_without_go_handles_readonly_entries() {
        go_cache_fixture(true);
    }

    #[test]
    fn mcp_clean_targets_keeps_large_preview_on_one_small_line() {
        let temp = tempfile::tempdir().unwrap();
        let mut cache = temp.path().join("go/pkg/mod");
        // Long paths make the uncapped preview exceed the size budget.
        for _ in 0..4 {
            cache.push("a".repeat(150));
        }
        fs::create_dir_all(&cache).unwrap();
        for index in 0..1_000 {
            fs::write(cache.join(format!("entry-{index}")), b"abc").unwrap();
        }
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o555)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_acari"))
            .arg("mcp")
            .env("HOME", temp.path())
            .env("ACARI_CONFIG_HOME", temp.path())
            .env("ACARI_DATA_HOME", temp.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "clean_targets", "arguments": {
                    "targets": ["Go Module Cache"], "dry_run": true
                }}
            })
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(output.status.success());
        assert!(
            output.stdout.len() < 1024 * 1024,
            "MCP response was {} bytes",
            output.stdout.len()
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1);
        let response: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let result = &response["result"]["structuredContent"]["results"][0];
        let warnings = &result["likely_not_removable"];
        assert_eq!(warnings["failed_paths"].as_array().unwrap().len(), 20);
        assert_eq!(warnings["failed_paths_total"], 1_000);
        assert_eq!(warnings["failed_paths_truncated"], true);
        assert_eq!(warnings["failed_bytes"], 3_000);
        assert_eq!(result["errors"], 0);
        assert_eq!(result["failed_paths_total"], 0);
        assert_eq!(result["failed_paths_truncated"], false);
    }

    fn go_cache_fixture(without_go: bool) {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("go/pkg/mod/example.test/module@v1");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("module.go"), b"package module\n").unwrap();
        fs::set_permissions(cache.join("module.go"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o555)).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_acari"));
        if without_go {
            let lsof = temp.path().join("lsof");
            fs::write(&lsof, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&lsof, fs::Permissions::from_mode(0o755)).unwrap();
            cmd.env("PATH", temp.path());
        }
        let mut child = cmd
            .arg("mcp")
            .env("HOME", temp.path())
            .env("ACARI_CONFIG_HOME", temp.path())
            .env("ACARI_DATA_HOME", temp.path())
            .env("GOMODCACHE", temp.path().join("untouched"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(),"{}",serde_json::json!({
            "id":1,"method":"tools/call","params":{"name":"clean_targets","arguments":{"targets":["Go Module Cache"],"dry_run":false}}
        })).unwrap();
        let output = child.wait_with_output().unwrap();
        let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let result = &response["result"]["structuredContent"]["results"][0];
        assert_eq!(result["errors"], 0, "{response}");
        assert!(result["freed"].as_u64().unwrap() > 0);
        assert_eq!(result["removed_logical_bytes"], result["freed"]);
        assert_eq!(result["estimated_logical_bytes"], result["estimated_bytes"]);
        assert_eq!(
            response["result"]["structuredContent"]["total_removed_logical_bytes"],
            result["freed"]
        );
        assert!(!cache.exists());
    }

    #[test]
    fn worktree_classification_protects_local_work() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("tracked"), "original").unwrap();
        git(&repo, &["add", "tracked"]);
        git(&repo, &["commit", "-m", "initial"]);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        for branch in ["TASK-1", "TASK-2", "TASK-3", "TASK-4", "TASK-5"] {
            let tree = tmp.path().join(branch);
            git(
                &repo,
                &["worktree", "add", "-b", branch, tree.to_str().unwrap()],
            );
            match branch {
                "TASK-1" => fs::write(tree.join("tracked"), "dirty").unwrap(),
                "TASK-2" => fs::write(tree.join("untracked"), "new").unwrap(),
                "TASK-3" => git(&tree, &["commit", "--allow-empty", "-m", "private"]),
                "TASK-5" => {
                    git(&tree, &["commit", "--allow-empty", "-m", "published"]);
                    git(&tree, &["update-ref", "refs/remotes/origin/topic", "HEAD"]);
                }
                _ => {}
            }
        }
        let list = acari::application::worktrees::inspect(&repo, 0, None, false).unwrap();
        let rows = serde_json::to_value(list).unwrap();
        for (branch, status) in [
            ("TASK-1", "DEV"),
            ("TASK-2", "DEV"),
            ("TASK-3", "DEV"),
            ("TASK-4", "MERGED"),
            ("TASK-5", "STALE"),
        ] {
            let row = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["card"] == branch)
                .unwrap();
            assert_eq!(row["status"], status);
        }
        assert!(
            acari::application::worktrees::inspect(
                &repo,
                0,
                Some(&tmp.path().join("TASK-3")),
                true
            )
            .is_err()
        );
        acari::application::worktrees::inspect(&repo, 0, Some(&tmp.path().join("TASK-4")), true)
            .unwrap();
        assert!(!tmp.path().join("TASK-4").exists());
    }

    #[test]
    fn partial_cleanup_records_failure_and_removes_siblings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let fifo = root.join("active.pipe");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        fs::write(root.join("data"), b"bytes").unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let target = CleanTarget {
            name: "cache".into(),
            path: root.to_string_lossy().to_string().into(),
            description: "fixture".into(),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };
        let mut failures = FailureDetails::default();
        let result = clean_target_detailed(
            &target,
            5,
            1,
            CleanMode::Execute,
            &mut |_| {},
            &Default::default(),
            &mut failures,
        );
        assert_eq!(result.reclaimed_bytes, 5);
        assert_eq!(result.errors, 1);
        assert_eq!(failures.failed_paths(), &[fifo.canonicalize().unwrap()]);
        assert_eq!(failures.failed_paths_total(), 1);
        assert!(!failures.failed_paths_truncated());
        assert!(!root.join("data").exists());
    }
}
