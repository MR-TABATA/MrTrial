//! 試用シナリオ: 評価の LLM 呼び出し（`claude -p`）。
//!
//! 隔離の方針（設計書 §9.3）:
//! - 道具なし（`--tools ""`）・設定の読み込みなし（`--safe-mode`・`--strict-mcp-config`・`--disable-slash-commands`）
//! - 空の使い捨てフォルダで実行・環境変数は最小（親の秘密は渡さない）・制限時間つき
//! - 本文は標準入力で渡す（引数には短い指示だけ）
//! 認証は API キー（`ANTHROPIC_API_KEY`）だけで、`--bare` を付ける。
//!
//! このモジュールの関数は、LLM を呼ぶ。呼ぶのは `mrtrial eval`（確認のあと）だけ。

use super::db::{ItemRow, NewEvaluation, TryDb};
use super::eval::{evaluation_json_schema_for, parse_evaluation, schema_version_for, verify_quotes, Evaluation};
use crate::ai_runner::{run_capture, EnvMode, RunOptions, StdinMode, TempWorkdir};
use anyhow::{anyhow, bail, Result};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct EvalConfig {
    pub program: String,
    pub model: Option<String>,
    pub max_budget_usd: Option<f64>,
    pub timeout: Duration,
}

impl Default for EvalConfig {
    fn default() -> Self {
        EvalConfig {
            program: "claude".to_string(),
            model: None,
            max_budget_usd: None,
            // 初期値（未計測。評価 1 件にかかる時間は、実際に回してから決める）
            timeout: Duration::from_secs(300),
        }
    }
}

/// 環境に API キーがあるか（値は持ち回らない）
pub fn api_key_in_env() -> bool {
    std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty())
}

/// API キーが無ければ、呼ぶ前に止める
pub fn require_api_key(has_api_key: bool) -> Result<()> {
    if !has_api_key {
        bail!("{}", crate::tr!("API キーがありません。アプリの「API キー」で登録するか、環境変数 ANTHROPIC_API_KEY を設定してください（何も送っていません）", "No API key. Register one in the app (API Key) or set ANTHROPIC_API_KEY (nothing was sent)"));
    }
    Ok(())
}

/// 引数に渡す短い指示。本文（取得した内容を含むプロンプト）は、標準入力で渡す。
pub const INSTRUCTION: &str =
    "標準入力の内容が、評価の依頼とデータです。依頼に従って評価し、指定された JSON スキーマに合う JSON だけで答えてください。";

/// 評価の対象（取得済みの品目と、組み立て済みのプロンプト）。
pub struct EvalTarget {
    pub item: ItemRow,
    pub fetch_id: i64,
    pub prompt: String,
    pub prompt_hash: String,
    /// 評価の深さ（1＝評価 1、2＝評価 2）。結果を、この深さで保存する
    pub depth: i64,
}

/// `claude -p` の引数。`depth` は評価の深さ（スキーマが、評価 2 だけ `components` を持つ）
pub fn build_eval_args(cfg: &EvalConfig, depth: i64) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    a.push("-p".into());
    a.push(INSTRUCTION.into());
    a.extend(["--tools", ""].map(String::from));
    a.extend(
        [
            "--safe-mode",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--output-format",
            "json",
        ]
        .map(String::from),
    );
    a.push("--json-schema".into());
    a.push(evaluation_json_schema_for(depth).to_string());
    a.push("--bare".into());
    if let Some(m) = &cfg.model {
        a.push("--model".into());
        a.push(m.clone());
    }
    if let Some(b) = cfg.max_budget_usd {
        a.push("--max-budget-usd".into());
        a.push(b.to_string());
    }
    a
}

pub fn env_mode() -> EnvMode {
    EnvMode::Minimal { keep: vec!["ANTHROPIC_API_KEY".to_string()], set: vec![] }
}

#[derive(Debug, Clone)]
pub struct CliResult {
    pub evaluation: Evaluation,
    /// 保存用（`structured_output` を、そのまま文字列にしたもの）
    pub structured_json: String,
    pub cost_usd: Option<f64>,
    pub session_id: Option<String>,
}

fn snippet(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{}…", t)
    } else {
        t
    }
}

/// `claude -p --output-format json` の出力から、評価を取り出す。
/// 項目名は公式文書（Agent SDK の結果メッセージ）にもとづく。CLI の実際の出力は未確認なので、無い項目は許す。
pub fn parse_cli_output(stdout: &str) -> Result<CliResult> {
    let text = stdout.trim();
    if text.is_empty() {
        bail!("{}", crate::tr!("出力が空です", "The output is empty"));
    }
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| anyhow!("{}", crate::tf!("出力が JSON ではありません: {}（先頭: {}）", "The output is not JSON: {} (starts with: {})", e, snippet(text, 200))))?;
    let obj = match &v {
        serde_json::Value::Array(items) => items
            .iter()
            .rev()
            .find(|x| x["type"].as_str() == Some("result"))
            .ok_or_else(|| anyhow!("{}", crate::tr!("結果のメッセージ（type: result）が見つかりません", "No result message (type: result) found")))?,
        other => other,
    };

    let subtype = obj["subtype"].as_str();
    let is_error = obj["is_error"].as_bool() == Some(true);
    if is_error || subtype.map_or(false, |s| s != "success") {
        let mut why = vec![format!("subtype: {}", subtype.unwrap_or("?"))];
        if let Some(r) = obj["result"].as_str().filter(|s| !s.is_empty()) {
            why.push(format!("result: {}", snippet(r, 300)));
        }
        if let Some(errs) = obj["errors"].as_array() {
            let joined: Vec<&str> = errs.iter().filter_map(|e| e.as_str()).collect();
            if !joined.is_empty() {
                why.push(format!("errors: {}", snippet(&joined.join("; "), 300)));
            }
        }
        if let Some(s) = obj["api_error_status"].as_i64() {
            why.push(format!("api_error_status: {}", s));
        }
        bail!("{}", crate::tf!("claude がエラーを返しました（{}）", "claude returned an error ({})", why.join(" / ")));
    }

    let so = match obj.get("structured_output") {
        None | Some(serde_json::Value::Null) => {
            bail!(
                "{}", crate::tf!("structured_output がありません（スキーマに合う出力が得られなかった）。result の先頭: {}", "No structured_output (no output matching the schema). Start of result: {}",
                snippet(obj["result"].as_str().unwrap_or(""), 200)))
        }
        Some(v) => v,
    };
    // 文字列で返ってきた場合は、その中身を JSON として読む
    let structured_json = match so {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let evaluation = parse_evaluation(&structured_json)?;
    Ok(CliResult {
        evaluation,
        structured_json,
        cost_usd: obj["total_cost_usd"].as_f64(),
        session_id: obj["session_id"].as_str().map(|s| s.to_string()),
    })
}

#[derive(Debug, Clone)]
pub struct EvalOutcome {
    pub ok: bool,
    pub version: Option<i64>,
    pub injection_level: Option<String>,
    pub cost_usd: Option<f64>,
    pub quote_failures: usize,
    pub error: Option<String>,
}

/// 1 件を評価して、結果（失敗も）を DB に追記する。LLM を呼ぶ。
pub async fn run_eval(db: &TryDb, t: &EvalTarget, cfg: &EvalConfig) -> Result<EvalOutcome> {
    let workdir = TempWorkdir::new("mrtrial-eval")?;
    let opts = RunOptions {
        stdin: StdinMode::Text(t.prompt.clone()),
        cwd: Some(workdir.path().to_path_buf()),
        env: env_mode(),
        timeout: Some(cfg.timeout),
        own_process_group: true,
    };
    let args = build_eval_args(cfg, t.depth);
    let started = Instant::now();
    let run = run_capture(&cfg.program, &args, &opts).await;
    let wall_ms = started.elapsed().as_millis() as i64;
    drop(workdir);

    let model = cfg.model.clone().unwrap_or_else(|| crate::tr!("(既定)", "(default)").to_string());
    match run.and_then(|cap| parse_cli_output(&cap.stdout)) {
        Ok(r) => {
            let files = db.fetch_files(t.fetch_id)?;
            let quote_failures = verify_quotes(&r.evaluation, &files).iter().filter(|c| !c.ok).count();
            let level = r.evaluation.injection.level.as_str();
            db.add_evaluation(&NewEvaluation { depth: t.depth,
                item_id: t.item.id,
                fetch_id: t.fetch_id,
                model: &model,
                prompt_hash: &t.prompt_hash,
                schema_version: schema_version_for(t.depth),
                result_json: Some(&r.structured_json),
                injection_level: Some(level),
                duration_ms: Some(wall_ms),
                cost_usd: r.cost_usd,
                ok: true,
                error: None,
            })?;
            Ok(EvalOutcome {
                ok: true,
                version: db.latest_evaluation(t.item.id)?.map(|e| e.version),
                injection_level: Some(level.to_string()),
                cost_usd: r.cost_usd,
                quote_failures,
                error: None,
            })
        }
        Err(e) => {
            let msg = snippet(&format!("{:#}", e), 1000);
            db.add_evaluation(&NewEvaluation { depth: t.depth,
                item_id: t.item.id,
                fetch_id: t.fetch_id,
                model: &model,
                prompt_hash: &t.prompt_hash,
                schema_version: schema_version_for(t.depth),
                result_json: None,
                injection_level: None,
                duration_ms: Some(wall_ms),
                cost_usd: None,
                ok: false,
                error: Some(&msg),
            })?;
            Ok(EvalOutcome {
                ok: false,
                version: db.latest_evaluation(t.item.id)?.map(|e| e.version),
                injection_level: None,
                cost_usd: None,
                quote_failures: 0,
                error: Some(msg),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::cli::plan_eval;
    use crate::trial::github::tests::fake_repo;
    use crate::trial::github::{fetch_repo, Limits};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn good_structured(quote: &str) -> serde_json::Value {
        json!({
            "summary": "デモのライブラリ",
            "kind": "library",
            "install": [{"method": "pip", "command": "pip install demo", "source": "README.md", "quote": quote}],
            "requires": {"runtimes": ["python"]},
            "risks": [],
            "injection": {"level": "low", "findings": []},
            "unknowns": ["出力はファイルにできるか"]
        })
    }

    fn envelope(structured: serde_json::Value) -> String {
        json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": "", "structured_output": structured,
            "total_cost_usd": 0.0123, "duration_ms": 4321, "session_id": "sess-1"
        })
        .to_string()
    }

    /// 偽の claude。引数・標準入力・作業フォルダ・環境を `dir` に書き出し、`stdout_text` を返す。
    fn write_fake_claude(dir: &Path, stdout_text: &str, exit_code: i32) -> String {
        let script = format!(
            "#!/bin/sh\n\
             cat > '{d}/stdin.txt'\n\
             printf '%s\\n' \"$@\" > '{d}/args.txt'\n\
             pwd > '{d}/cwd.txt'\n\
             env > '{d}/env.txt'\n\
             printf '%s' '{out}'\n\
             exit {code}\n",
            d = dir.display(),
            out = stdout_text.replace('\'', "'\\''"),
            code = exit_code
        );
        let path = dir.join("fake-claude");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    fn setup_target() -> (TryDb, EvalTarget) {
        let db = TryDb::open_in_memory().unwrap();
        let (http, repo) = fake_repo();
        let sid = db.create_session("").unwrap();
        let (item, _) = db.add_item(sid, &repo.canonical_url(), &repo.full_name()).unwrap();
        db.save_fetch(item, &fetch_repo(&http, &repo, &Limits::default()).unwrap()).unwrap();
        let (mut targets, _) = plan_eval(&db, sid, 1).unwrap();
        (db, targets.remove(0))
    }

    /// 評価 2 の対象（評価 2 の上限で取った取得から作る。`skills/a/SKILL.md` を含む）
    fn setup_target_depth_2() -> (TryDb, EvalTarget) {
        let db = TryDb::open_in_memory().unwrap();
        let (mut http, repo) = fake_repo();
        let base = "https://api.github.com/repos/o/r";
        let sha = crate::trial::github::tests::SHA;
        let tree = r#"{"truncated":false,"tree":[
            {"path":"README.md","type":"blob","size":20},
            {"path":"skills/a/SKILL.md","type":"blob","size":16}
        ]}"#;
        http.routes.insert(format!("{}/git/trees/{}?recursive=1", base, sha), (200, tree.as_bytes().to_vec()));
        http.routes.insert(format!("{}/contents/skills/a/SKILL.md?ref={}", base, sha), (200, b"---\nname: a\n---".to_vec()));
        let sid = db.create_session("").unwrap();
        let (item, _) = db.add_item(sid, &repo.canonical_url(), &repo.full_name()).unwrap();
        db.save_fetch_with(item, &fetch_repo(&http, &repo, &Limits::depth2()).unwrap(), true).unwrap();
        let (mut targets, _) = plan_eval(&db, sid, 2).unwrap();
        (db, targets.remove(0))
    }

    #[test]
    fn args_are_isolated_and_prompt_is_not_in_argv() {
        let cfg = EvalConfig { model: Some("sonnet".into()), max_budget_usd: Some(0.5), ..EvalConfig::default() };
        let a = build_eval_args(&cfg, 1);
        assert_eq!(a[0], "-p");
        assert_eq!(a[1], INSTRUCTION);
        let i = a.iter().position(|x| x == "--tools").unwrap();
        assert_eq!(a[i + 1], "", "道具は、空（なし）");
        for flag in ["--safe-mode", "--strict-mcp-config", "--disable-slash-commands", "--no-session-persistence"] {
            assert!(a.iter().any(|x| x == flag), "{flag}");
        }
        let j = a.iter().position(|x| x == "--output-format").unwrap();
        assert_eq!(a[j + 1], "json");
        let k = a.iter().position(|x| x == "--json-schema").unwrap();
        let schema: serde_json::Value = serde_json::from_str(&a[k + 1]).unwrap();
        assert_eq!(schema["type"], "object");
        assert!(a.windows(2).any(|w| w[0] == "--model" && w[1] == "sonnet"));
        assert!(a.windows(2).any(|w| w[0] == "--max-budget-usd" && w[1] == "0.5"));
        assert!(a.iter().any(|x| x == "--bare"));
        assert!(!a.iter().any(|x| x == "--dangerously-skip-permissions"));
        assert!(!build_eval_args(&EvalConfig::default(), 1).iter().any(|x| x == "--model"));
    }

    #[test]
    fn nothing_is_called_without_an_api_key() {
        assert!(require_api_key(false).is_err());
        assert!(require_api_key(true).is_ok());
    }

    #[test]
    fn env_passes_only_the_api_key() {
        match env_mode() {
            EnvMode::Minimal { keep, set } => {
                assert_eq!(keep, vec!["ANTHROPIC_API_KEY"]);
                assert!(set.is_empty());
            }
            _ => panic!(),
        }
    }

    #[test]
    fn parses_success_array_form_and_string_structured_output() {
        let r = parse_cli_output(&envelope(good_structured("pip install demo"))).unwrap();
        assert_eq!(r.cost_usd, Some(0.0123));
        assert_eq!(r.session_id.as_deref(), Some("sess-1"));
        assert_eq!(r.evaluation.summary, "デモのライブラリ");

        let arr = format!("[{{\"type\":\"system\"}},{}]", envelope(good_structured("x")));
        assert!(parse_cli_output(&arr).is_ok());

        let as_string = json!({"type":"result","subtype":"success","structured_output": good_structured("x").to_string()}).to_string();
        assert!(parse_cli_output(&as_string).is_ok());
    }

    #[test]
    fn parse_rejects_errors_missing_output_and_garbage() {
        let e = parse_cli_output(&json!({"type":"result","subtype":"error_max_budget_usd","is_error":true,"errors":["上限"]}).to_string())
            .unwrap_err().to_string();
        assert!(e.contains("error_max_budget_usd") && e.contains("上限"), "{e}");

        let e = parse_cli_output(&json!({"type":"result","subtype":"success","is_error":true,"result":"API error","api_error_status":529}).to_string())
            .unwrap_err().to_string();
        assert!(e.contains("529"), "{e}");

        let e = parse_cli_output(&json!({"type":"result","subtype":"success","result":"自由な文章"}).to_string()).unwrap_err().to_string();
        assert!(e.contains("structured_output がありません") && e.contains("自由な文章"), "{e}");

        assert!(parse_cli_output("").is_err());
        assert!(parse_cli_output("not json").is_err());
        assert!(parse_cli_output("[{\"type\":\"system\"}]").is_err());
        // スキーマに合わない中身
        let bad = json!({"type":"result","subtype":"success","structured_output":{"summary":"x"}}).to_string();
        assert!(parse_cli_output(&bad).is_err());
    }

    #[tokio::test]
    async fn run_eval_success_saves_row_and_isolates_the_child() {
        let (db, target) = setup_target();
        let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
        // 引用の 1 つは本文に無い
        let program = write_fake_claude(dir.path(), &envelope(good_structured("このとおりの文は本文に無い")), 0);
        let cfg = EvalConfig { program, model: Some("m1".into()), timeout: Duration::from_secs(20), ..EvalConfig::default() };

        let secret = format!("MRTRIAL_RUNNER_SECRET_{}", std::process::id());
        std::env::set_var(&secret, "leak-me");
        let out = run_eval(&db, &target, &cfg).await.unwrap();
        std::env::remove_var(&secret);

        assert!(out.ok, "{:?}", out.error);
        assert_eq!(out.version, Some(1));
        assert_eq!(out.injection_level.as_deref(), Some("low"));
        assert_eq!(out.cost_usd, Some(0.0123));
        assert_eq!(out.quote_failures, 1);

        let row = db.latest_evaluation(target.item.id).unwrap().unwrap();
        assert!(row.ok && row.model == "m1" && row.cost_usd == Some(0.0123));
        assert_eq!(row.injection_level.as_deref(), Some("low"));
        assert_eq!(db.get_item(target.item.id).unwrap().unwrap().status, "evaluated");

        // 本文は標準入力で届き、引数には短い指示だけ
        let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
        assert_eq!(stdin, target.prompt);
        let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
        assert!(args.contains("--tools") && args.contains("--safe-mode") && args.contains("m1"));
        assert!(!args.contains("# demo"), "プロンプトの本文が引数に入っていない");
        // 作業フォルダは、プロジェクトでも HOME でもなく、実行後に消えている
        let cwd = std::fs::read_to_string(dir.path().join("cwd.txt")).unwrap();
        let cwd = cwd.trim();
        assert!(cwd.contains("mrtrial-eval"), "{cwd}");
        assert!(!Path::new(cwd).exists(), "評価のあと、作業フォルダが消えている");
        // 親の変数は、子に渡らない
        let env = std::fs::read_to_string(dir.path().join("env.txt")).unwrap();
        assert!(!env.contains("leak-me"), "親の変数が子に漏れた");
        assert!(env.contains("PATH="));
    }

    /// 評価 2: 評価 2 の取得を、評価 2 のスキーマ（`components` つき）で評価し、結果を、深さ 2・スキーマ版 4 で保存する。足すものの名前を作ると、照合で見つかる
    #[tokio::test]
    async fn run_eval_depth_2_saves_depth_schema_version_and_checks_components() {
        let (db, target) = setup_target_depth_2();
        let item = target.item.id;
        assert_eq!(target.depth, 2);
        assert!(target.prompt.contains("skills/a/SKILL.md") && target.prompt.contains("`components`"));

        let mut structured = good_structured("# demo");
        structured["components"] = json!([
            {"kind": "skill", "name": "a", "source": "skills/a/SKILL.md", "quote": "name: a"},
            {"kind": "skill", "name": "ghost", "source": "skills/a/SKILL.md", "quote": "name: ghost"}
        ]);
        let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
        let program = write_fake_claude(dir.path(), &envelope(structured), 0);
        let cfg = EvalConfig { program, model: Some("m".into()), timeout: Duration::from_secs(20), ..EvalConfig::default() };
        let out = run_eval(&db, &target, &cfg).await.unwrap();
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(out.quote_failures, 1, "作った名前（ghost）だけが、照合で見つかる");
        let row = db.latest_evaluation(item).unwrap().unwrap();
        assert_eq!((row.depth, row.schema_version), (2, 4));
        assert_eq!(row.fetch_id, target.fetch_id);
        let ev = parse_evaluation(row.result_json.as_deref().unwrap()).unwrap();
        assert_eq!(ev.components.len(), 2);
        let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
        assert!(args.contains("components"), "評価 2 のスキーマを渡す");
    }

    /// 評価 1 は、今までどおり: スキーマに `components` が無く、深さ 1・版 3 で保存する
    #[tokio::test]
    async fn run_eval_depth_1_keeps_schema_version_3_and_no_components_in_the_schema() {
        let (db, target) = setup_target();
        assert_eq!(target.depth, 1);
        let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
        let program = write_fake_claude(dir.path(), &envelope(good_structured("# demo")), 0);
        let cfg = EvalConfig { program, timeout: Duration::from_secs(20), ..EvalConfig::default() };
        assert!(run_eval(&db, &target, &cfg).await.unwrap().ok);
        let row = db.latest_evaluation(target.item.id).unwrap().unwrap();
        assert_eq!((row.depth, row.schema_version), (1, 3));
        assert!(!std::fs::read_to_string(dir.path().join("args.txt")).unwrap().contains("components"));
    }

    #[tokio::test]
    async fn run_eval_failures_are_recorded_and_do_not_mark_evaluated() {
        for (label, stdout_text, code) in [
            ("非 JSON", "plain text".to_string(), 0),
            ("structured_output 無し", json!({"type":"result","subtype":"success","result":"x"}).to_string(), 0),
            ("異常終了", String::new(), 3),
            ("エラー結果", json!({"type":"result","subtype":"error_max_turns","is_error":true}).to_string(), 0),
        ] {
            let (db, target) = setup_target();
            let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
            let program = write_fake_claude(dir.path(), &stdout_text, code);
            let cfg = EvalConfig { program, timeout: Duration::from_secs(20), ..EvalConfig::default() };
            let out = run_eval(&db, &target, &cfg).await.unwrap();
            assert!(!out.ok, "{label}");
            assert!(out.error.is_some(), "{label}");
            let row = db.latest_evaluation(target.item.id).unwrap().unwrap();
            assert!(!row.ok && row.result_json.is_none(), "{label}");
            assert_eq!(db.get_item(target.item.id).unwrap().unwrap().status, "fetched", "{label}");
        }
    }

    /// 評価 2 が失敗しても、記録は、深さ 2・スキーマ版 4 のまま残る（評価 1 の失敗として並ばない）。失敗の種類ごとに確かめる
    #[tokio::test]
    async fn a_failed_depth_2_evaluation_is_recorded_with_depth_2_and_schema_version_4() {
        for (label, stdout_text, code) in [
            ("非 JSON", "plain text".to_string(), 0),
            ("structured_output 無し", json!({"type":"result","subtype":"success","result":"x"}).to_string(), 0),
            ("異常終了", String::new(), 1),
            ("エラー結果", json!({"type":"result","subtype":"error_max_turns","is_error":true}).to_string(), 0),
        ] {
            let (db, target) = setup_target_depth_2();
            let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
            let program = write_fake_claude(dir.path(), &stdout_text, code);
            let cfg = EvalConfig { program, timeout: Duration::from_secs(20), ..EvalConfig::default() };
            let out = run_eval(&db, &target, &cfg).await.unwrap();
            assert!(!out.ok, "{label}");
            let row = db.latest_evaluation(target.item.id).unwrap().unwrap();
            assert!(!row.ok && row.result_json.is_none(), "{label}");
            assert_eq!((row.depth, row.schema_version), (2, 4), "{label}: 失敗でも、深さと版は、評価 2 のもの");
            assert_eq!(row.fetch_id, target.fetch_id, "{label}");
        }
        // 実行ファイルが無い・時間切れ（子を動かせない失敗）も、同じ
        let (db, target) = setup_target_depth_2();
        let cfg = EvalConfig { program: "/no/such/claude".into(), timeout: Duration::from_secs(5), ..EvalConfig::default() };
        assert!(!run_eval(&db, &target, &cfg).await.unwrap().ok);
        let row = db.latest_evaluation(target.item.id).unwrap().unwrap();
        assert_eq!((row.ok, row.depth, row.schema_version), (false, 2, 4), "実行ファイルが無い");
        let (db, target) = setup_target_depth_2();
        let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
        let program = write_fake_claude(dir.path(), "", 0);
        std::fs::write(&program, "#!/bin/sh\nsleep 5\n").unwrap();
        let cfg = EvalConfig { program, timeout: Duration::from_millis(300), ..EvalConfig::default() };
        assert!(!run_eval(&db, &target, &cfg).await.unwrap().ok);
        let row = db.latest_evaluation(target.item.id).unwrap().unwrap();
        assert_eq!((row.ok, row.depth, row.schema_version), (false, 2, 4), "時間切れ");
        // 失敗の評価 2 のあとも、評価 1 の取得・評価は、別のまま
        assert!(db.latest_fetch_at_depth(target.item.id, 1).unwrap().is_none());
    }

    #[tokio::test]
    async fn run_eval_missing_program_and_timeout_are_recorded_failures() {
        let (db, target) = setup_target();
        let cfg = EvalConfig { program: "/no/such/claude".into(), ..EvalConfig::default() };
        let out = run_eval(&db, &target, &cfg).await.unwrap();
        assert!(!out.ok && out.error.unwrap().contains("起動に失敗"));

        let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake").unwrap();
        let slow = dir.path().join("slow");
        std::fs::write(&slow, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = EvalConfig { program: slow.display().to_string(), timeout: Duration::from_millis(300), ..EvalConfig::default() };
        let started = Instant::now();
        let out = run_eval(&db, &target, &cfg).await.unwrap();
        assert!(!out.ok && out.error.unwrap().contains("制限時間"));
        assert!(started.elapsed() < Duration::from_secs(10));
        // 失敗の履歴も、版として残る
        assert_eq!(db.latest_evaluation(target.item.id).unwrap().unwrap().version, 2);
    }
}
