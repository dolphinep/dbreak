//! X10 tests: recorded streams (`tests/fixtures/`), and a fake CLI script
//! in a temp folder for the process side. No test starts a real CLI.

use super::*;
use crate::ai::Turn;
use serde_json::json;

fn tools(evs: &[CliEv]) -> Vec<(String, String)> {
    evs.iter()
        .filter_map(|e| match e {
            CliEv::ToolStart { id, name, .. } => Some((id.clone(), tool_name(name))),
            _ => None,
        })
        .collect()
}

fn text(evs: &[CliEv]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            CliEv::Text(t) | CliEv::Final(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

const FINAL_START: &str = "Almost even: paid 134";

#[test]
fn every_fixture_parses_to_text_tools_and_usage() {
    for kind in CliKind::ALL {
        let evs = parse_all(kind, fixture(kind));
        let t = text(&evs);
        assert!(t.contains(FINAL_START), "{kind:?}: {t}");
        assert!(t.contains("```sql"), "{kind:?}");
        // Streamed text is not repeated by the full message.
        assert_eq!(t.matches(FINAL_START).count(), 1, "{kind:?}: {t}");
        let names: Vec<String> = tools(&evs).into_iter().map(|(_, n)| n).collect();
        assert_eq!(names[..2], ["describe_table", "run_query"], "{kind:?}");
        let ends = evs
            .iter()
            .filter(|e| matches!(e, CliEv::ToolEnd { .. }))
            .count();
        assert_eq!(ends, names.len(), "{kind:?}");
        assert!(
            evs.iter()
                .any(|e| matches!(e, CliEv::Usage(u) if u.input_tokens > 0 && u.output_tokens > 0)),
            "{kind:?}"
        );
        assert!(
            !evs.iter().any(|e| matches!(e, CliEv::Error(_))),
            "{kind:?}"
        );
    }
}

#[test]
fn claude_counts_cached_input_and_reads_tool_results() {
    let evs = parse_all(CliKind::ClaudeCode, fixture(CliKind::ClaudeCode));
    let u = evs
        .iter()
        .find_map(|e| match e {
            CliEv::Usage(u) => Some(*u),
            _ => None,
        })
        .unwrap();
    assert_eq!((u.input_tokens, u.output_tokens), (7010, 214));
    let end = evs
        .iter()
        .find_map(|e| match e {
            CliEv::ToolEnd { id, text, is_error } if id == "toolu_02" => {
                Some((text.clone(), *is_error))
            }
            _ => None,
        })
        .unwrap();
    assert!(!end.1);
    let out = output_from_text("run_query", &end.0, false);
    assert_eq!(out.summary, "3 rows");
    let rows = out.shown.unwrap();
    assert_eq!(rows.columns, ["status", "orders"]);
    assert_eq!(rows.rows[0], [Some("paid".into()), Some("134".into())]);
}

#[test]
fn codex_failed_tool_call_is_an_error_card() {
    let evs = parse_all(CliKind::Codex, fixture(CliKind::Codex));
    assert!(evs.iter().any(|e| matches!(
        e,
        CliEv::ToolEnd { id, text, is_error: true } if id == "item_3" && text.starts_with("refused")
    )));
}

#[test]
fn not_logged_in_streams_are_errors() {
    for (kind, f) in [
        (
            CliKind::ClaudeCode,
            include_str!("../../../tests/fixtures/claude-code-not-logged-in.jsonl"),
        ),
        (
            CliKind::Codex,
            include_str!("../../../tests/fixtures/codex-not-logged-in.jsonl"),
        ),
    ] {
        let evs = parse_all(kind, f);
        let err = evs
            .iter()
            .find_map(|e| match e {
                CliEv::Error(m) => Some(m.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{kind:?}: no error"));
        assert!(
            looks_like_auth_error(&err) || kind == CliKind::Codex,
            "{err}"
        );
    }
    assert!(looks_like_auth_error("Not logged in · Please run /login"));
    assert!(!looks_like_auth_error("relation \"x\" does not exist"));
}

#[test]
fn claude_max_turns_is_a_note_not_an_error() {
    let evs = parse_all(
        CliKind::ClaudeCode,
        r#"{"type":"result","subtype":"error_max_turns","is_error":true,"usage":{"input_tokens":1,"output_tokens":1}}"#,
    );
    assert!(
        evs.iter()
            .any(|e| matches!(e, CliEv::Note(n) if n.contains("turn limit")))
    );
    assert!(!evs.iter().any(|e| matches!(e, CliEv::Error(_))));
}

#[test]
fn copilot_plain_text_lines_are_the_answer() {
    let evs = parse_all(CliKind::Copilot, "Hello\nworld");
    assert_eq!(text(&evs), "Hello\nworld\n");
}

#[test]
fn tool_names_lose_the_server_prefix() {
    for raw in [
        "mcp__dbreak__run_query",
        "dbreak__run_query",
        "dbreak-run_query",
        "run_query",
    ] {
        assert_eq!(tool_name(raw), "run_query", "{raw}");
    }
}

#[test]
fn prompt_flattens_the_conversation() {
    let req = ChatRequest {
        system: "SYSTEM + schema".into(),
        turns: vec![
            Turn {
                role: Role::User,
                text: "first".into(),
            },
            Turn {
                role: Role::Assistant,
                text: "answer".into(),
            },
            Turn {
                role: Role::User,
                text: "second".into(),
            },
        ],
    };
    let p = prompt(&req, true);
    assert!(p.starts_with("SYSTEM + schema"));
    assert!(p.contains(TOOL_NOTE));
    assert!(p.contains("User: first") && p.contains("Assistant: answer"));
    assert!(
        p.trim_end()
            .ends_with("--- the user's question ---\nsecond")
    );
    assert!(prompt(&req, false).contains(NO_TOOL_NOTE));
}

#[test]
fn withheld_rows_summary() {
    let o = output_from_text(
        "run_query",
        r#"{"columns":[{"name":"a","type":"int4"}],"rows_withheld":true,"privacy":"schema_only"}"#,
        false,
    );
    assert!(o.withheld);
    assert_eq!(o.summary, "rows withheld (privacy)");
    let d = output_from_text(
        "describe_table",
        r#"{"schema":"shop","name":"orders","columns":[{"name":"id"},{"name":"status"}]}"#,
        false,
    );
    assert_eq!(d.summary, "shop.orders: 2 columns");
    let e = output_from_text("run_query", "refused: not a read-only statement", true);
    assert!(e.is_error);
}

#[test]
fn cli_cards_keep_fifty_rows_like_the_mcp_path() {
    let rows: Vec<Value> = (0..60).map(|i| json!([i])).collect();
    let text = json!({"columns": [{"name": "id"}], "rows": rows}).to_string();
    let o = output_from_text("run_query", &text, false);
    assert_eq!(
        o.shown.as_ref().map(|s| s.rows.len()),
        Some(crate::ai::agent::CARD_ROWS)
    );
    assert_eq!(o.summary, "60 rows");
}

fn endpoint() -> McpEndpoint {
    McpEndpoint {
        url: "http://127.0.0.1:41234/mcp".into(),
        bearer: "0123abcd".into(),
    }
}

#[test]
fn endpoint_debug_hides_the_bearer() {
    // Review S23.
    let d = format!("{:?}", endpoint());
    assert!(d.contains("127.0.0.1:41234"));
    assert!(!d.contains("0123abcd"), "{d}");
}

#[test]
fn plans_point_every_cli_at_the_per_run_server_only() {
    let dir = Path::new("/tmp/run");
    let m = endpoint();
    for kind in CliKind::ALL {
        let cli = AgentCli::new(kind, PathBuf::from("x"));
        let p = cli.plan(&PlanIn {
            prompt: "Q",
            mcp: Some(&m),
            max_turns: 5,
            dir,
            model: None,
        });
        let all = format!("{:?} {:?} {:?}", p.args, p.files, p.env);
        assert!(all.contains("127.0.0.1:41234"), "{kind:?}: {all}");
        match kind {
            CliKind::ClaudeCode => {
                assert!(p.args.contains(&"--strict-mcp-config".to_owned()));
                assert!(
                    p.args
                        .windows(2)
                        .any(|w| w[0] == "--tools" && w[1].is_empty())
                );
                assert!(
                    p.args
                        .windows(2)
                        .any(|w| w[0] == "--max-turns" && w[1] == "5")
                );
                assert!(
                    p.args
                        .windows(2)
                        .any(|w| w[0] == "--permission-mode" && w[1] == "dontAsk")
                );
                assert_eq!(p.stdin.as_deref(), Some("Q"));
            }
            CliKind::Codex => {
                assert!(p.args.contains(&"--ephemeral".to_owned()));
                // Review W1: the user's config.toml (and its mcp_servers)
                // is not loaded; nothing points Codex at another home.
                assert!(p.args.contains(&"--ignore-user-config".to_owned()));
                assert!(!p.env.iter().any(|(k, _)| k == "CODEX_HOME"));
                assert!(
                    p.args
                        .windows(2)
                        .any(|w| w[0] == "--disable" && w[1] == "shell_tool")
                );
                assert_eq!(
                    p.env,
                    [(codex::BEARER_ENV.to_owned(), "0123abcd".to_owned())]
                );
                // The bearer itself is not on the command line.
                assert!(!p.args.iter().any(|a| a.contains("0123abcd")));
            }
            CliKind::Copilot => {
                // Review W1: every built-in kind denied, every built-in tool
                // hidden, and only DBreak's server allowed.
                for kind in ["shell", "write", "read", "url", "memory"] {
                    assert!(
                        p.args
                            .windows(2)
                            .any(|w| w[0] == "--deny-tool" && w[1] == kind),
                        "{kind}"
                    );
                }
                let excluded = p
                    .args
                    .iter()
                    .find_map(|a| a.strip_prefix("--excluded-tools="))
                    .expect("--excluded-tools");
                for t in ["bash", "view", "glob", "web_fetch", "task"] {
                    assert!(excluded.split(',').any(|e| e == t), "{t}");
                }
                let allowed: Vec<&String> = p
                    .args
                    .windows(2)
                    .filter(|w| w[0] == "--allow-tool")
                    .map(|w| &w[1])
                    .collect();
                assert_eq!(allowed, [SERVER_NAME]);
                assert!(!p.args.iter().any(|a| a.starts_with("--allow-all")));
                assert!(!p.env.iter().any(|(k, _)| k == "COPILOT_HOME"));
            }
            CliKind::Gemini => {
                assert_eq!(p.cwd, PathBuf::from("work"));
                let s: Value = serde_json::from_str(&p.files[0].1).unwrap();
                assert_eq!(s["mcpServers"]["dbreak"]["trust"], true);
                assert!(
                    s["tools"]["exclude"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("run_shell_command"))
                );
            }
        }
        // Without tools: no MCP server at all.
        let p = cli.plan(&PlanIn {
            prompt: "Q",
            mcp: None,
            max_turns: 5,
            dir,
            model: None,
        });
        let all = format!("{:?} {:?} {:?}", p.args, p.files, p.env);
        assert!(!all.contains("127.0.0.1"), "{kind:?}");
    }
}

// ------------------------------------------------------------ fake CLI

#[cfg(unix)]
mod fake_cli {
    use super::*;
    use crate::ai::AiResult;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex as StdMutex;
    use std::sync::mpsc;

    struct Fake {
        dir: PathBuf,
        capture: PathBuf,
        program: PathBuf,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// A script that records its arguments, environment, stdin and the
    /// files of its working folder, then prints `stream` (or runs `tail`).
    fn fake(tag: &str, stream: &str, tail: &str) -> Fake {
        let dir =
            std::env::temp_dir().join(format!("dbreak-fake-cli-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let capture = dir.join("capture");
        std::fs::create_dir_all(&capture).unwrap();
        let fixture = dir.join("stream.jsonl");
        std::fs::write(&fixture, stream).unwrap();
        let program = dir.join("fake-cli");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{c}/args.txt'\nenv > '{c}/env.txt'\ncat > '{c}/stdin.txt'\ncp -R \"$(pwd)/.\" '{c}/cwd'\ncat '{f}'\n{tail}\n",
            c = capture.display(),
            f = fixture.display(),
        );
        std::fs::write(&program, body).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        Fake {
            dir,
            capture,
            program,
        }
    }

    fn ask(cli: &AgentCli, cancel: &AtomicBool) -> (AiResult<Usage>, Vec<AiEvent>) {
        let events = StdMutex::new(Vec::new());
        let on = |e: AiEvent| events.lock().unwrap().push(e);
        let req = ChatRequest {
            system: "DBreak system".into(),
            turns: vec![Turn {
                role: Role::User,
                text: "Which order statuses are most common?".into(),
            }],
        };
        let r = cli.run_blocking(&req, &on, cancel);
        (r, events.into_inner().unwrap())
    }

    fn files_under(p: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                files_under(&p, out);
            } else {
                out.push(p);
            }
        }
    }

    #[test]
    fn a_run_streams_cards_and_leaves_nothing_behind() {
        for kind in CliKind::ALL {
            let f = fake(kind.id(), fixture(kind), "exit 0");
            let scratch = f.dir.join("scratch");
            std::fs::create_dir_all(&scratch).unwrap();
            let (tx, rx) = mpsc::channel();
            // The server's record wins over what the CLI echoed: here
            // with rows the model never saw (privacy schema_only).
            tx.send(ToolRecord {
                name: "run_query".into(),
                input: json!({"sql": "select status, count(*) as orders from shop.orders group by status order by orders desc", "limit": 20, "source": "shop"}),
                out: ToolOutput {
                    for_model: "{\"rows_withheld\":true}".into(),
                    summary: "3 rows (withheld from the model)".into(),
                    withheld: true,
                    ..Default::default()
                },
            })
            .unwrap();
            let mut cli =
                AgentCli::new(kind, f.program.clone()).with_tools(endpoint(), rx, Box::new(()));
            cli.scratch = Some(scratch.clone());
            let (r, ev) = ask(&cli, &AtomicBool::new(false));
            let usage = r.unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            assert!(usage.input_tokens > 0, "{kind:?}");
            let text: String = ev
                .iter()
                .filter_map(|e| match e {
                    AiEvent::Delta(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(text.matches(FINAL_START).count(), 1, "{kind:?}: {text}");
            let ends: Vec<&ToolOutput> = ev
                .iter()
                .filter_map(|e| match e {
                    AiEvent::ToolEnd { out, .. } => Some(out),
                    _ => None,
                })
                .collect();
            assert!(ends.len() >= 2, "{kind:?}");
            assert!(
                ends.iter()
                    .any(|o| o.withheld && o.summary.contains("withheld")),
                "{kind:?}: the record was not used"
            );
            // The run folder is gone.
            assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0, "{kind:?}");
            // Never a credential of the CLIs in what DBreak wrote or passed.
            let env = std::fs::read_to_string(f.capture.join("env.txt")).unwrap();
            for bad in [
                "ANTHROPIC_API_KEY=",
                "CLAUDE_CODE_OAUTH_TOKEN=",
                "OPENAI_API_KEY=",
                "GH_TOKEN=",
                "GITHUB_TOKEN=",
                "GEMINI_API_KEY=",
                "PGPASSWORD=",
            ] {
                assert!(!env.contains(bad), "{kind:?}: {bad}");
            }
            assert_eq!(
                env.contains("DBREAK_MCP_BEARER=0123abcd"),
                kind == CliKind::Codex,
                "{kind:?}"
            );
            let mut written = Vec::new();
            files_under(&f.capture.join("cwd"), &mut written);
            for p in &written {
                let body = std::fs::read_to_string(p)
                    .unwrap_or_default()
                    .to_lowercase();
                for bad in ["sk-ant", "oauth", "token", "api_key", "apikey", "cookie"] {
                    assert!(!body.contains(bad), "{kind:?}: {bad} in {}", p.display());
                }
                assert!(
                    body.contains("127.0.0.1:41234"),
                    "{kind:?}: {}",
                    p.display()
                );
            }
            if matches!(
                kind,
                CliKind::ClaudeCode | CliKind::Copilot | CliKind::Gemini
            ) {
                assert_eq!(written.len(), 1, "{kind:?}: {written:?}");
            }
            // The prompt went in on stdin (Copilot: as an argument).
            let stdin = std::fs::read_to_string(f.capture.join("stdin.txt")).unwrap();
            let args = std::fs::read_to_string(f.capture.join("args.txt")).unwrap();
            let carrier = if kind == CliKind::Copilot {
                &args
            } else {
                &stdin
            };
            assert!(carrier.contains("Which order statuses"), "{kind:?}");
            assert!(carrier.contains(TOOL_NOTE), "{kind:?}");
        }
    }

    #[test]
    fn not_logged_in_says_how_to_log_in() {
        let f = fake(
            "auth",
            include_str!("../../../tests/fixtures/claude-code-not-logged-in.jsonl"),
            "exit 1",
        );
        let cli = AgentCli::new(CliKind::ClaudeCode, f.program.clone());
        let (r, _) = ask(&cli, &AtomicBool::new(false));
        let e = r.unwrap_err().to_string();
        assert!(
            e.contains("not logged in") && e.contains("claude auth login"),
            "{e}"
        );
        assert!(e.contains("DBreak never sees that login"), "{e}");
    }

    #[test]
    fn stderr_is_shown_without_secrets() {
        let f = fake(
            "stderr",
            "",
            "echo 'boom: network down' >&2; echo 'Authorization: Bearer abc' >&2; exit 2",
        );
        let cli = AgentCli::new(CliKind::Codex, f.program.clone());
        let (r, _) = ask(&cli, &AtomicBool::new(false));
        let e = r.unwrap_err().to_string();
        assert!(e.contains("boom: network down"), "{e}");
        assert!(!e.contains("abc"), "{e}");
    }

    #[test]
    fn stop_and_timeout_end_the_run() {
        let f = fake("stop", "", "sleep 30");
        let mut cli = AgentCli::new(CliKind::ClaudeCode, f.program.clone());
        let cancel = AtomicBool::new(true);
        let t0 = Instant::now();
        let (r, ev) = ask(&cli, &cancel);
        assert!(r.is_ok());
        assert!(ev.contains(&AiEvent::Note("stopped".into())));
        assert!(t0.elapsed() < Duration::from_secs(10));
        cli.timeout = Duration::from_millis(400);
        let (r, _) = ask(&cli, &AtomicBool::new(false));
        assert!(r.unwrap_err().to_string().contains("did not finish within"));
    }

    #[test]
    fn dropping_the_provider_drops_the_per_run_server() {
        struct Flag(std::sync::Arc<AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let gone = std::sync::Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::channel();
        let cli = AgentCli::new(CliKind::ClaudeCode, PathBuf::from("x")).with_tools(
            endpoint(),
            rx,
            Box::new(Flag(gone.clone())),
        );
        assert!(!gone.load(Ordering::Relaxed));
        drop(cli);
        assert!(gone.load(Ordering::Relaxed));
    }
}

/// Review S15: one spec row per CLI, in `CliKind::ALL` order, and the MCP
/// server entries keep the shape each CLI reads.
#[test]
fn specs_follow_kind_order_and_mcp_shapes() {
    for (i, kind) in CliKind::ALL.into_iter().enumerate() {
        assert_eq!(SPECS[i].kind, kind);
        assert_eq!(kind.spec().kind, kind);
    }
    let claude = mcp_servers(CliKind::ClaudeCode, "http://127.0.0.1:9/mcp", "b");
    assert_eq!(
        claude.to_string(),
        r#"{"dbreak":{"type":"http","url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer b"}}}"#
    );
    let copilot = mcp_servers(CliKind::Copilot, "u", "b");
    assert_eq!(
        copilot.to_string(),
        r#"{"dbreak":{"type":"http","url":"u","headers":{"Authorization":"Bearer b"},"tools":["*"]}}"#
    );
    let gemini = mcp_servers(CliKind::Gemini, "u", "b");
    assert_eq!(
        gemini.to_string(),
        r#"{"dbreak":{"httpUrl":"u","headers":{"Authorization":"Bearer b"},"trust":true,"timeout":60000}}"#
    );
}

/// Review #54: run folders never default to the shared temp folder.
#[cfg(unix)]
#[test]
fn run_folders_default_to_a_per_user_base() {
    let base = default_scratch();
    assert!(
        !base.starts_with(std::env::temp_dir()),
        "{}",
        base.display()
    );
}

#[test]
fn a_picked_model_reaches_every_cli_as_model_flag() {
    let dir = Path::new("/tmp/run");
    for kind in CliKind::ALL {
        let cli = AgentCli::new(kind, PathBuf::from("x"));
        let plan = |model| {
            cli.plan(&PlanIn {
                prompt: "Q",
                mcp: None,
                max_turns: 5,
                dir,
                model,
            })
        };
        let p = plan(Some(" opus "));
        let at = p.args.iter().position(|a| a == "--model");
        assert_eq!(
            at.and_then(|i| p.args.get(i + 1)).map(String::as_str),
            Some("opus"),
            "{kind:?}: {:?}",
            p.args
        );
        if kind == CliKind::Codex {
            // Codex reads the prompt from stdin: "-" stays the last word.
            assert_eq!(p.args.last().map(String::as_str), Some("-"));
        }
        assert!(!plan(None).args.iter().any(|a| a == "--model"));
        assert!(!plan(Some("  ")).args.iter().any(|a| a == "--model"));
    }
}

#[test]
fn config_folder_goes_in_the_clis_own_variable_only_when_set() {
    let d = Path::new("/some/profile");
    assert_eq!(
        config_env_pair(CliKind::ClaudeCode, Some(d)),
        vec![("CLAUDE_CONFIG_DIR".to_owned(), "/some/profile".to_owned())]
    );
    assert_eq!(config_env_pair(CliKind::Codex, Some(d))[0].0, "CODEX_HOME");
    assert!(config_env_pair(CliKind::ClaudeCode, None).is_empty());
    assert!(config_env_pair(CliKind::ClaudeCode, Some(Path::new(""))).is_empty());
}

#[test]
fn an_expired_oauth_login_counts_as_an_auth_error() {
    assert!(looks_like_auth_error(
        "Failed to authenticate: OAuth session expired and could not be refreshed"
    ));
    assert!(!looks_like_auth_error("relation \"orders\" does not exist"));
}
