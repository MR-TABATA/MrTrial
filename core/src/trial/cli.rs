//! 試用シナリオ: `mrtrial ...` のサブコマンド。
//! LLM を呼ぶのは `eval`（`--dry-run` なし）だけ。呼ぶ前に、件数・モデル・送る量を出して、確認する（`--yes` で省略）。

use super::db::{EvaluationRow, FetchRow, ItemRow, TryDb};
use super::runner::{api_key_in_env, require_api_key, run_eval, EvalConfig, EvalTarget};
use super::eval::{
    build_prompt, fnv1a_hex, parse_evaluation, schema_version_for, verify_quotes, Kind, PromptInput,
};
use super::github::{fetch_repo, CurlGet, HttpGet, Limits};
use super::apple_container::AppleContainer;
use super::isolation::Isolation;
use super::plan::{plan_evaluation, Status};
use super::egress::Tool;
use super::run::{execute, execute_with, pick_host_port, prepare, sanitize_for_terminal, Limits as RunLimits, RunReport, ServeHooks, ServeOpts, StopReason};
use super::url::parse_github_url;
use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Subcommand};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Args, Debug)]
pub struct TryArgs {
    /// Records database (default: ~/.mrtrial/try.db) / 記録の SQLite（既定: ~/.mrtrial/try.db）
    #[arg(long, global = true)]
    pub db: Option<PathBuf>,

    #[command(subcommand)]
    pub cmd: TryCmd,
}

#[derive(Subcommand, Debug)]
pub enum TryCmd {
    /// Register GitHub URLs (creates a session) / GitHub の URL を登録する（新しいセッションを作る）
    Add {
        /// GitHub repository URLs / GitHub のリポジトリ URL（複数可）
        #[arg(required = true, num_args = 1..)]
        urls: Vec<String>,
        /// Session note / セッションのメモ
        #[arg(long, default_value = "")]
        note: String,
        /// Add to this session instead of creating one; a repository already registered elsewhere is reused / 新しいセッションを作らず、このセッションに追加する。同じリポジトリが、ほかのセッションにあれば、新しい行を作らず、それを使う（外してあれば、戻す）
        #[arg(long)]
        session: Option<i64>,
        /// Output JSON / 結果を JSON で出す（窓が読む形。登録できなかった入力と、その理由も入る）
        #[arg(long, default_value_t = false)]
        json: bool,
    },

    /// Remove an item from the list (the record is kept) / 品目を、一覧から外す（記録は消さない。同じ URL をもう一度登録すると、戻る）
    Remove {
        /// Item ID / 品目の ID
        item_id: i64,
    },

    /// Fetch README, manifests, install scripts and license (nothing is run) / 登録した URL の、読む対象（README・設定ファイルなど）を取得して保存する（実行はしない）
    Fetch {
        /// Session ID (default: latest) / セッション ID（省略時は最新）
        session: Option<i64>,
        /// Fetch again / 取得済みのものも、取り直す
        #[arg(long, default_value_t = false)]
        again: bool,
        /// Fetch again only if the default branch moved (or files were missed last time) / 既定のブランチが進んだとき（または前回読めなかったファイルがあるとき）だけ取り直す
        #[arg(long, default_value_t = false, conflicts_with = "again")]
        if_changed: bool,
        /// Only this item / この品目（ID）だけを対象にする
        #[arg(long)]
        item: Option<i64>,
        /// Also fetch the README in this language for display (not evaluated), e.g. ja / この言語の README があれば、表示用に取る（評価には使わない）。例: ja
        #[arg(long)]
        readme_lang: Option<String>,
        /// 1 = Glance (README-centred, as before) / 2 = Scrutiny (adds the settings and description files, never code) / 取得の深さ。1 は今までどおり、2 は設定・説明のファイルも読む（コードは読まない）
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(i64).range(1..=2))]
        depth: i64,
    },

    /// Evaluate with the LLM (shows the plan and asks first) / 評価する（LLM を呼ぶ）。実行前に件数・モデル・送る量を出して、確認する
    Eval {
        /// Session ID (default: latest) / セッション ID（省略時は最新）
        session: Option<i64>,
        /// Print the prompt only (no LLM call) / LLM を呼ばず、送るプロンプトを表示するだけ
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Print the plan only (no LLM call) / LLM を呼ばず、評価の予定（件数・送る量・モデル・認証）だけを表示する（プロンプトは出さない）
        #[arg(long, default_value_t = false)]
        summary_only: bool,
        /// Only this item / この品目（ID）だけを対象にする
        #[arg(long)]
        item: Option<i64>,
        /// Skip the confirmation / 確認を省略する
        #[arg(long, default_value_t = false)]
        yes: bool,
        /// Model to use / 使うモデル
        #[arg(long)]
        model: Option<String>,
        /// Spending limit per call in USD / 1 回あたりの上限額（USD）
        #[arg(long)]
        max_budget_usd: Option<f64>,
        /// claude executable / 呼ぶ claude の実行ファイル
        #[arg(long, default_value = "claude")]
        claude: String,
        /// Time limit per item in seconds / 1 件あたりの制限時間（秒）
        #[arg(long, default_value_t = 300)]
        timeout_secs: u64,
        /// 1 = Glance (as before) / 2 = Scrutiny (needs `mrtrial fetch --depth 2` first) / 評価の深さ。2 は、先に `mrtrial fetch --depth 2` が要る
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(i64).range(1..=2))]
        depth: i64,
    },

    /// Write a report / レポートを出す
    Report {
        /// Session ID (default: latest) / セッション ID（省略時は最新）
        session: Option<i64>,
        /// md or json / md または json
        #[arg(long, default_value = "md")]
        format: String,
        /// Output file (default: stdout) / 書き出すファイル（省略時は標準出力）
        #[arg(short, long)]
        output: Option<PathBuf>,
    },

    /// Check which install commands can run (no LLM, no container, nothing run) / 保存済みの評価の入れ方を、実行できるか検査して出す（LLM もコンテナも使わない・何も実行しない）
    Plan {
        /// Session ID (default: latest) / セッション ID（省略時は最新）
        session: Option<i64>,
        /// md or json / md または json（窓が読む形）
        #[arg(long, default_value = "md")]
        format: String,
    },

    /// Run an allowed command in Apple Container (asks in the terminal; there is no --yes) / 検査を通った入れ方を、隔離（Apple Container）で実行する。端末で、承認が要る（`--yes` は無い）
    Run {
        /// Item ID / 品目の ID
        item_id: i64,
        /// Command numbers from `mrtrial plan`, comma separated / 実行するコマンドの番号（`mrtrial plan` の # の番号。カンマ区切り）
        #[arg(long, required = true, value_delimiter = ',')]
        pick: Vec<usize>,
        /// Process a bundled sample file with the README's usage example / 見本のファイルを、README の使用例で処理する
        #[arg(long, conflicts_with = "serve")]
        sample: bool,
        /// Open outbound traffic for these tools only, for this run only: uvx, pip, npm, github (comma separated) / 外向きの通信を、この道具の宛先だけ、この実行の間だけ開ける（uvx・pip・npm・github。カンマ区切り）。付けなければ、指定なしで、外向きはすべて閉じられる
        #[arg(long, value_delimiter = ',', value_parser = parse_tool)]
        allow: Vec<Tool>,
        /// container executable / 呼ぶ container の実行ファイル
        #[arg(long, default_value = "container")]
        container: String,
        /// Number of CPUs / CPU の数
        #[arg(long)]
        cpus: Option<u32>,
        /// Memory in MB / メモリ（MB）
        #[arg(long)]
        memory_mb: Option<u32>,
        /// Time limit per command (s) / 1 コマンドの時間の上限（秒。既定 600・未計測の初期値）
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        timeout_secs: Option<u64>,
        /// Total time limit (s) / 全体の時間の上限（秒。既定 1800・未計測の初期値）
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        total_secs: Option<u64>,
        /// Run the last command as a server on this container port (published on 127.0.0.1 only) / サーバー型: 最後のコマンドを、サーバーとして起動する。コンテナ側で待ち受けるポート（この Mac の 127.0.0.1 にだけ公開）
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        serve: Option<u16>,
        /// Arguments appended to the server command (space separated, no quotes) / サーバー型: サーバーのコマンドの末尾に足す引数（空白で区切る。引用符は使えない）。例: "web --host 0.0.0.0 --no-browser"。
        /// README のコマンドとは違うものになるので、承認の画面に、足した引数が出る
        #[arg(long, requires = "serve", allow_hyphen_values = true)]
        serve_args: Option<String>,
    },

    /// List sessions / セッションの一覧
    List,

    /// Show one item / 1 件（品目 ID）の詳細
    Show {
        /// Item ID / 品目の ID
        item_id: i64,
        /// md or json / md または json（窓が読む形）
        #[arg(long, default_value = "md")]
        format: String,
    },

    /// List all items as JSON / 品目の一覧（外していないもの全部・新しい順・セッションをまたぐ）。窓が読む JSON
    Items,

    /// Translate the README (calls the LLM, asks first) / README を翻訳する（LLM を呼ぶ。呼ぶ前に確認する。Ctrl-C で中断できる）。訳は保存して、同じ原文には再び呼ばない
    Translate {
        /// Item ID / 品目の ID
        item_id: i64,
        /// Target language, e.g. ja / 訳す先の言語（例: ja）
        #[arg(long)]
        lang: String,
        /// Skip the confirmation / 確認を省く
        #[arg(long, default_value_t = false)]
        yes: bool,
        #[arg(long)]
        model: Option<String>,
        /// claude executable / claude の実行ファイル
        #[arg(long, default_value = "claude")]
        claude: String,
    },

    /// Search GitHub repositories (api.github.com only, no LLM) / GitHub のリポジトリを検索する（通信は api.github.com だけ・LLM は使わない・登録はしない）
    Search {
        /// Search words (GitHub search syntax) / 検索する言葉（GitHub の検索の書き方が使える）
        #[arg(long, allow_hyphen_values = true)]
        query: String,
    },

    /// Print a repository's README before adding it (api.github.com only, no LLM, nothing saved) / 登録の前に README を読む（通信は api.github.com だけ・LLM は使わない・何も保存しない）
    Preview {
        /// owner/repo or URL / owner/repo か URL
        repo: String,
    },

    /// Create a .command file to approve and run in Terminal (runs nothing) / 端末で承認して実行するための、起動用のファイル（.command）を作って、そのパスを出す。何も実行しない。
    /// 承認は、開いた端末の中で行う（窓は、端末を開くだけ）
    LaunchScript {
        /// Item ID / 品目の ID
        item_id: i64,
        /// Command numbers from `mrtrial plan` / 実行するコマンドの番号（`mrtrial plan` の # の番号。カンマ区切り）
        #[arg(long, required = true, value_delimiter = ',')]
        pick: Vec<usize>,
        /// Process a bundled sample file / 見本の実行にする（`mrtrial run --sample` と同じ）
        #[arg(long, conflicts_with = "serve")]
        sample: bool,
        /// Open outbound traffic for these tools (`mrtrial run --allow` と同じ)
        #[arg(long, value_delimiter = ',', value_parser = parse_tool)]
        allow: Vec<Tool>,
        /// Server mode: container port / サーバー型にする（`mrtrial run --serve` と同じ）。コンテナ側のポート
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        serve: Option<u16>,
        /// Arguments appended to the server command / サーバーのコマンドの末尾に足す引数（`mrtrial run --serve-args` と同じ）
        #[arg(long, requires = "serve", allow_hyphen_values = true)]
        serve_args: Option<String>,
    },

    /// Evaluation history of a URL across sessions / 同じ URL の評価の履歴（セッションをまたぐ）
    History {
        /// GitHub repository URL / GitHub のリポジトリ URL
        url: String,
    },
}

pub fn default_db_path() -> Result<PathBuf> {
    crate::paths::default_db_path()
}

pub async fn run(args: TryArgs) -> Result<()> {
    run_with(args, &CurlGet).await
}

pub async fn run_with(args: TryArgs, http: &dyn HttpGet) -> Result<()> {
    let path = match &args.db {
        Some(p) => p.clone(),
        None => default_db_path()?,
    };
    let db = TryDb::open(&path)?;
    match args.cmd {
        TryCmd::Add { urls, note, session, json } => {
            if json {
                let out = add_items(&db, &urls, &note, session)?;
                print!("{}", add_outcome_json(&out)?);
                Ok(())
            } else {
                cmd_add(&db, &urls, &note, session)
            }
        }
        TryCmd::Remove { item_id } => cmd_remove(&db, item_id),
        TryCmd::Fetch { session, again, if_changed, item, readme_lang, depth } => cmd_fetch_at(&db, http, session, again, if_changed, item, readme_lang, depth),
        TryCmd::Eval { session, dry_run, summary_only, item, yes, model, max_budget_usd, claude, timeout_secs, depth } => {
            let opts = EvalOpts { session, item, dry_run, summary_only, yes, model, max_budget_usd, program: claude, timeout_secs, depth, has_api_key: api_key_in_env() };
            cmd_eval(&db, &opts, &tty_confirm).await
        }
        TryCmd::Report { session, format, output } => {
            let sid = resolve_session(&db, session)?;
            let text = match format.as_str() {
                "md" => render_report_md(&db, sid)?,
                "json" => render_report_json(&db, sid)?,
                other => bail!("{}", crate::tf!("--format は md か json です: {}", "--format is md or json: {}", other)),
            };
            match output {
                Some(p) => {
                    std::fs::write(&p, &text).with_context(|| crate::tf!("書き出せませんでした: {}", "Could not write: {}", p.display()))?;
                    println!("{}", crate::tf!("✓ レポートを書き出しました: {}", "✓ Wrote the report: {}", p.display()));
                }
                None => print!("{}", text),
            }
            Ok(())
        }
        TryCmd::Run { item_id, pick, sample, allow, container, cpus, memory_mb, timeout_secs, total_secs, serve, serve_args } => {
            let mut limits = RunLimits::default();
            if let Some(t) = timeout_secs {
                limits.per_command = std::time::Duration::from_secs(t);
            }
            if let Some(t) = total_secs {
                limits.total = std::time::Duration::from_secs(t);
            }
            let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let serve_flag = flag.clone();
            let mut ac = AppleContainer::new(&container, flag.clone());
            ac.cpus = cpus;
            ac.memory_mb = memory_mb;
            let handle = tokio::runtime::Handle::current();
            // 承認されたあとにだけ、Ctrl-C を「中断（片付けへ進む）」に変える。承認の入力中は、普通の Ctrl-C のまま
            let confirm = move |msg: &str| -> Result<bool> {
                let ok = tty_confirm_strict(msg)?;
                if ok {
                    let f = flag.clone();
                    handle.spawn(async move {
                        loop {
                            if tokio::signal::ctrl_c().await.is_err() {
                                break;
                            }
                            if f.swap(true, std::sync::atomic::Ordering::SeqCst) {
                                eprintln!("{}", crate::tr!("\n（片付けの途中です。コンテナを消し終えるまで、待ってください）", "\n(Still cleaning up. Please wait until the container is deleted)"));
                            } else {
                                eprintln!("{}", crate::tr!("\n中断します。残りのコマンドは実行せず、コンテナを消します…", "\nInterrupting. The remaining commands will not run; deleting the container…"));
                            }
                        }
                    });
                }
                Ok(ok)
            };
            let extra: Vec<String> = serve_args.as_deref().unwrap_or("").split_whitespace().map(|s| s.to_string()).collect();
            let (report, egress_text) = tokio::task::spawn_blocking(move || -> Result<(RunReport, String)> {
                let report = match serve {
                    None if sample => {
                        let report = cmd_run_sample(&db, item_id, &pick, &allow, &ac, &limits, &confirm)?;
                        if let Some(id) = report.run_id {
                            print!("{}", render_sample_result(&db, id)?);
                        }
                        report
                    }
                    None => cmd_run(&db, item_id, &pick, &allow, &ac, &limits, &confirm)?,
                    Some(cp) => {
                        let probe = |port: u16| http_probe(port);
                        let hold = |url: &str, log: &str, alive: &dyn Fn() -> bool, max: std::time::Duration| tty_hold(url, log, alive, max, &serve_flag);
                        let hooks = ServeHooks { probe: &probe, hold: &hold };
                        cmd_run_serve(&db, item_id, &pick, &allow, cp, &extra, &ac, &limits, &confirm, &hooks)?
                    }
                };
                let text = match report.run_id {
                    Some(id) => render_egress(&db, id)?,
                    None => String::new(),
                };
                Ok((report, text))
            })
            .await
                .map_err(|e| anyhow!("{}", crate::tf!("実行の処理が異常終了しました: {}", "The run ended abnormally: {}", e)))??;
            println!("{}", report.summary());
            print!("{}", egress_text);
            match (report.status.as_str(), report.run_id) {
                ("ok", Some(id)) => println!("{}", crate::tf!("記録: 実行 {}（`runs` / `run_commands`）", "Record: run {} (`runs` / `run_commands`)", id)),
                ("declined", _) => {}
                (_, id) => bail!("{}", crate::tf!("実行は、正常に終わりませんでした（記録: 実行 {}）", "The run did not finish successfully (record: run {})", id.map(|i| i.to_string()).unwrap_or_else(|| "-".into()))),
            }
            Ok(())
        }
        TryCmd::Plan { session, format } => {
            let sid = resolve_session(&db, session)?;
            match format.as_str() {
                "md" => print!("{}", render_plan(&db, sid)?),
                "json" => print!("{}", render_plan_json(&db, sid)?),
                other => bail!("{}", crate::tf!("--format は md か json です: {}", "--format is md or json: {}", other)),
            }
            Ok(())
        }
        TryCmd::List => {
            print!("{}", render_list(&db)?);
            Ok(())
        }
        TryCmd::Show { item_id, format } => {
            match format.as_str() {
                "md" => print!("{}", render_show(&db, item_id)?),
                "json" => print!("{}", render_item_json(&db, item_id)?),
                other => bail!("{}", crate::tf!("--format は md か json です: {}", "--format is md or json: {}", other)),
            }
            Ok(())
        }
        TryCmd::Items => {
            print!("{}", render_items_json(&db)?);
            Ok(())
        }
        TryCmd::Translate { item_id, lang, yes, model, claude } => {
            let cfg = EvalConfig { program: claude, model, timeout: std::time::Duration::from_secs(600), ..EvalConfig::default() };
            cmd_translate(&db, item_id, &lang, yes, api_key_in_env(), &cfg, &tty_confirm).await
        }
        TryCmd::Search { query } => {
            print!("{}", render_search_json(&db, http, &query)?);
            Ok(())
        }
        TryCmd::Preview { repo } => {
            print!("{}", render_preview_json(http, &repo)?);
            Ok(())
        }
        TryCmd::LaunchScript { item_id, pick, sample, allow, serve, serve_args } => {
            let ls = serve.map(|port| LaunchServe { port, args: serve_args.unwrap_or_default() });
            let script = if sample {
                cmd_launch_sample_script(&db, &path, args.db.is_some(), item_id, &pick)?
            } else {
                cmd_launch_script(&db, &path, args.db.is_some(), item_id, &pick, ls.as_ref())?
            };
            add_allow_to_script(&script, item_id, &pick, &allow)?;
            println!("{}", script.display());
            Ok(())
        }
        TryCmd::History { url } => {
            let repo = parse_github_url(&url)?;
            print!("{}", render_history(&db, &repo.full_name())?);
            Ok(())
        }
    }
}

/// 実行の承認。**端末でしか受け付けない**（`--yes` も、パイプも、使えない）。承認は、自動化しない。
fn tty_confirm_strict(message: &str) -> Result<bool> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("{}", crate::tr!("実行の承認は、端末でしか行えません（`--yes` はありません）。何も実行していません", "Approving a run is only possible in a terminal (there is no `--yes`). Nothing was run"));
    }
    ask_with_details(message, &mut std::io::stdin().lock(), &mut std::io::stderr())
}

/// 要点を出して聞く。`d` なら全文を出して、もう一度聞く。`y` / `yes` 以外は、実行しない
fn ask_with_details(message: &str, input: &mut dyn std::io::BufRead, out: &mut dyn std::io::Write) -> Result<bool> {
    let (summary, details) = message.split_once(crate::trial::run::DETAILS_MARK).unwrap_or((message, ""));
    write!(out, "{summary}")?;
    loop {
        out.flush()?;
        let mut line = String::new();
        input.read_line(&mut line)?;
        match line.trim().to_lowercase().as_str() {
            "d" if !details.is_empty() => write!(out, "\n{details}")?,
            a => return Ok(matches!(a, "y" | "yes")),
        }
    }
}

/// `--allow` の値（uvx・pip・npm・github）。ほかの名前は、受け付けない
fn parse_tool(s: &str) -> std::result::Result<Tool, String> {
    Tool::parse(s).ok_or_else(|| crate::tf!("`{}` は、開けられる道具ではありません（{}）", "`{}` is not a tool that can be opened ({})", s, Tool::ALL.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(" / ")))
}

/// 端末で開く起動用のファイルの `mrtrial run …` に、`--allow` を足す（`--pick` の直後。見本の `--sample` は、そのあと）。
/// 道具の名前は、決まった名前だけなので、シェルに渡して安全
fn add_allow_to_script(script: &std::path::Path, item_id: i64, picks: &[usize], allow: &[Tool]) -> Result<()> {
    if allow.is_empty() {
        return Ok(());
    }
    let body = std::fs::read_to_string(script)?;
    let run = format!(" run {} --pick {}", item_id, picks.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(","));
    if body.matches(&run).count() != 1 {
        bail!("{}", crate::tr!("起動用のファイルに、`--allow` を足せませんでした（実行の行が見つかりません）", "Could not add `--allow` to the launch file (the run line was not found)"));
    }
    let flag = format!("{} --allow {}", run, allow.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(","));
    std::fs::write(script, body.replacen(&run, &flag, 1))?;
    Ok(())
}

/// 実行後に出す、外向きの通信の記録。ボタンを押さなかった実行は、何も出さない（外へ出る道が、なかったので）。
/// 拒否したホストのうち、まだ押していないボタンの宛先に当たるものは、次の実行で足す `--allow` を案内する（その場では、開けない）
pub fn render_egress(db: &TryDb, run_id: i64) -> Result<String> {
    let Some(v) = egress_view(db, run_id)? else { return Ok(String::new()) };
    let rec = &v.record;
    let mut out = crate::tf!("通信の記録（押したボタン: {}）\n", "Outbound traffic (buttons pressed: {})\n", rec.tools.join(", "));
    if rec.entries.is_empty() {
        out.push_str(crate::tr!("  通信はありませんでした\n", "  There was no traffic\n"));
    }
    for e in &rec.entries {
        let host = sanitize_for_terminal(&e.host);
        let n = e.count;
        match (e.verdict.as_str(), &e.reason) {
            ("allow", None) => out.push_str(&crate::tf!("  許可  {}:{} ×{}\n", "  allowed  {}:{} x{}\n", host, e.port, n)),
            ("allow", Some(r)) => out.push_str(&crate::tf!("  許可  {}:{} ×{}（つながらなかった: {}）\n", "  allowed  {}:{} x{} (could not connect: {})\n", host, e.port, n, sanitize_for_terminal(r))),
            (_, r) => out.push_str(&crate::tf!("  拒否  {}:{} ×{}（{}）\n", "  denied   {}:{} x{} ({})\n", host, e.port, n, sanitize_for_terminal(r.as_deref().unwrap_or("-")))),
        }
    }
    if rec.dropped > 0 {
        out.push_str(&crate::tf!("  ※ 拒否の種類が多すぎて、新しい拒否 {} 件は、記録していません\n", "  * Too many kinds of denials; {} new denials were not recorded\n", rec.dropped));
    }
    if !v.suggest.is_empty() {
        let mut all: Vec<&str> = rec.tools.iter().map(|s| s.as_str()).collect();
        all.extend(v.suggest.iter().map(|t| t.as_str()));
        out.push_str(&crate::tf!("  開けるなら、次の実行で足してください（この実行では、開けていません）: --allow {}\n", "  To open them, add this on the next run (nothing was opened during this run): --allow {}\n", all.join(",")));
    }
    if !v.uncovered.is_empty() {
        let others: Vec<String> = v.uncovered.iter().map(|h| sanitize_for_terminal(h)).collect();
        out.push_str(&crate::tf!("  どのボタンにも無いホスト（この版では、開ける方法がありません）: {}\n", "  Hosts no button covers (this version has no way to open them): {}\n", others.join(", ")));
    }
    Ok(out)
}

/// 通信の記録と、拒否したホストの案内（端末の表示と、窓の JSON が、同じものを使う）
pub struct EgressView {
    pub record: super::db::EgressRecord,
    /// 次の実行で足すと、拒否したホストを開けられる道具（押していないものだけ）
    pub suggest: Vec<Tool>,
    /// どのボタンにも無い、拒否したホスト
    pub uncovered: Vec<String>,
}

pub fn egress_view(db: &TryDb, run_id: i64) -> Result<Option<EgressView>> {
    let Some(record) = db.run_egress(run_id)? else { return Ok(None) };
    // 拒否したホストのうち、まだ押していないボタンの宛先。**押した道具が開けている宛先は、案内しない**
    // （動かす段で閉じたあとの拒否は、意図どおり。そこで別の道具を勧めると、他人のコードが走る間も道が開いてしまう）。
    // PyPI の宛先は、uvx と pip のどちらにもあるので、実行したコマンドが uvx のときだけ uvx を、それ以外は pip を勧める
    let used_uvx = db.list_run_commands(run_id)?.iter().any(|c| super::egress::is_uvx_command(&c.argv));
    let pressed = |t: Tool| record.tools.iter().any(|x| x == t.as_str());
    let mut suggest: Vec<Tool> = Vec::new();
    for e in record.entries.iter().filter(|e| e.verdict == "deny") {
        let owners: Vec<Tool> = Tool::ALL.into_iter().filter(|t| t.hosts().contains(&e.host.as_str())).collect();
        if owners.is_empty() || owners.iter().any(|t| pressed(*t)) {
            continue;
        }
        let pick = if owners.contains(&Tool::Uvx) && owners.contains(&Tool::Pip) { if used_uvx { Tool::Uvx } else { Tool::Pip } } else { owners[0] };
        if !suggest.contains(&pick) {
            suggest.push(pick);
        }
    }
    let mut uncovered: Vec<String> = Vec::new();
    for e in record.entries.iter().filter(|e| e.verdict == "deny" && e.host.contains('.') && !Tool::ALL.iter().any(|t| t.hosts().contains(&e.host.as_str()))) {
        if !uncovered.contains(&e.host) {
            uncovered.push(e.host.clone());
        }
    }
    Ok(Some(EgressView { record, suggest, uncovered }))
}

/// 窓が読む JSON の、実行ごとの通信の記録（ボタンを押さなかった実行は null）
fn egress_json(db: &TryDb, run_id: i64) -> Result<serde_json::Value> {
    let Some(v) = egress_view(db, run_id)? else { return Ok(serde_json::Value::Null) };
    Ok(serde_json::json!({
        "tools": v.record.tools,
        "dropped": v.record.dropped,
        "entries": v.record.entries.iter().map(|e| serde_json::json!({
            "verdict": e.verdict, "host": shown(&e.host), "port": e.port, "count": e.count, "reason": e.reason.as_deref().map(shown),
        })).collect::<Vec<_>>(),
        "suggest": v.suggest.iter().map(|t| t.as_str()).collect::<Vec<_>>(),
        "uncovered": v.uncovered.iter().map(|h| shown(h)).collect::<Vec<_>>(),
    }))
}

/// 窓が読む JSON の、開けられる道具の表（宛先は、core の表が唯一の根拠。窓に、二重に持たせない）
fn egress_tools_json() -> serde_json::Value {
    serde_json::json!(Tool::ALL.iter().map(|t| serde_json::json!({"name": t.as_str(), "hosts": t.hosts()})).collect::<Vec<_>>())
}

/// 保存済みの評価から、選んだ入れ方を確定して、承認 → 隔離で実行する。承認の方法は、呼び出し側が渡す。
/// 保存済みの評価（最後に成功したもの）と、その入れ方の検査結果。`try run` と、`launch-script` が使う
struct ItemPlan {
    row: EvaluationRow,
    ev: super::eval::Evaluation,
    plan: Vec<super::plan::PlanEntry>,
}

fn plan_for_item(db: &TryDb, item_id: i64) -> Result<ItemPlan> {
    let item = db.get_item(item_id)?.ok_or_else(|| anyhow!("{}", crate::tf!("品目 {} がありません", "There is no item {}", item_id)))?;
    let row = db
        .main_ok_evaluation(item_id)?
        .ok_or_else(|| anyhow!("{}", crate::tf!("{} には、評価がありません。先に `mrtrial eval` を実行してください", "{} has no evaluation. Run `mrtrial eval` first", item.repo)))?;
    let latest = db.latest_fetch(item_id)?;
    let (fetch, _) = fetch_used_for_report(db, &latest, &Some(row.clone()))?;
    let files = match &fetch {
        Some(f) => db.fetch_files(f.id)?,
        None => vec![],
    };
    let ev = parse_evaluation(row.result_json.as_deref().unwrap_or(""))
        .map_err(|e| anyhow!("{}", crate::tf!("保存された評価を読めません: {}", "Could not read the saved evaluation: {}", e)))?;
    let plan = plan_evaluation(&ev, &files);
    Ok(ItemPlan { row, ev, plan })
}

/// 端末で承認して実行するための、起動用のファイルを作る。**作る前に**、品目・評価・番号を検査する
/// （実行できない番号で、端末だけが開いて、エラーを出して閉じる、ということを避ける）。何も実行しない。
/// 起動用のファイルに入れる、サーバー型の指定
#[derive(Debug, Clone)]
pub struct LaunchServe {
    pub port: u16,
    pub args: String,
}

pub fn cmd_launch_sample_script(db: &TryDb, db_path: &std::path::Path, db_given: bool, item_id: i64, picks: &[usize]) -> Result<PathBuf> {
    prepare_sample(db, item_id, picks)?; // 試せない品目・番号違いは、端末を開く前にエラー
    let script = cmd_launch_script(db, db_path, db_given, item_id, picks, None)?;
    let body = std::fs::read_to_string(&script)?;
    let run = format!(" run {} --pick {}", item_id, picks.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(","));
    std::fs::write(&script, body.replacen(&run, &format!("{} --sample", run), 1))?;
    Ok(script)
}

pub fn cmd_launch_script(db: &TryDb, db_path: &std::path::Path, db_given: bool, item_id: i64, picks: &[usize], serve: Option<&LaunchServe>) -> Result<PathBuf> {
    if let Some(s) = serve {
        if s.port == 0 {
            bail!("{}", crate::tr!("ポートは、1 以上の数字です", "The port must be 1 or higher"));
        }
        if s.args.chars().any(|c| c.is_control()) {
            bail!("{}", crate::tr!("足す引数に、改行などの制御文字は使えません", "Extra arguments can't contain line breaks or control characters"));
        }
    }
    let ip = plan_for_item(db, item_id)?; // 品目が無い・評価が無い・評価を読めない → エラー
    prepare(item_id, Some(ip.row.id), &ip.plan, picks)?; // 番号が範囲外・実行できない候補・複数の環境の混在 → エラー
    let exe = std::env::current_exe().context(crate::tr!("この実行ファイルの場所を調べられませんでした", "Could not find where this executable is"))?;
    // 端末は、別の場所（ホーム）で開く。相対パスのままだと、記録が見つからなくなるので、絶対パスにする
    let abs_db = std::path::absolute(db_path).context(crate::tr!("記録の置き場を、絶対パスにできませんでした", "Could not make the record path absolute"))?;
    let dir = abs_db.parent().map(|p| p.join("launch")).ok_or_else(|| anyhow!("{}", crate::tr!("記録の置き場が分かりません", "Could not tell where the records are")))?;
    write_launch_script_serve(&dir, &exe, if db_given { Some(abs_db.as_path()) } else { None }, item_id, picks, serve)
}

/// 返事を待つ時間（1 回分）
const PROBE_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// 続けてこの回数、返事が無ければ「停止」。接続を断られる（落ちた）ときは数秒、返事が遅いだけなら約 30 秒で当たる
const MAX_MISSES: u32 = 6;

/// ホストの 127.0.0.1:<ポート> から、HTTP の返事が届くか。
/// 接続できるだけでは足りない: 公開ポートは、ホスト側の中継が先に接続を受ける作りかもしれず（実機で未確認）、
/// その場合、中のサーバーが起動に失敗していても、接続は成功する。返事の先頭が `HTTP/` であることまで見る。
/// HTTP で応答しないサーバーは、起動していても、失敗になる（承認の画面に書いてある）。
pub fn http_probe(port: u16) -> bool {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut s) = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500)) else {
        return false;
    };
    // 1 度に 1 件しか処理できないサーバーは、重い処理の間、返事が遅れる。短くしすぎると、使っている最中に止めてしまう
    let t = Some(PROBE_REPLY_TIMEOUT);
    if s.set_read_timeout(t).is_err() || s.set_write_timeout(t).is_err() {
        return false;
    }
    if s.write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").is_err() {
        return false;
    }
    let mut buf = [0u8; 5];
    matches!(s.read_exact(&mut buf), Ok(())) && &buf == b"HTTP/"
}

/// 動かし続ける間の判定（1 回分）。応答の失敗が `MAX_MISSES` 回続けば「停止」、上限を超えれば「時間切れ」
pub fn hold_step(misses: &mut u32, alive: bool, elapsed: std::time::Duration, max: std::time::Duration) -> Option<StopReason> {
    if elapsed >= max {
        return Some(StopReason::Time);
    }
    *misses = if alive { 0 } else { *misses + 1 };
    if *misses >= MAX_MISSES {
        Some(StopReason::Died)
    } else {
        None
    }
}

/// 起動の知らせ。ログは長いので先に出し、URL と止め方を、最後（端末でいちばん下）に置く
fn ready_message(url: &str, log: &str, max_secs: u64) -> String {
    let mut s = String::from("\n");
    if !log.trim().is_empty() {
        s.push_str(crate::tr!("  ログの末尾:\n", "  End of the log:\n"));
        for l in sanitize_for_terminal(log).lines() {
            s.push_str(&format!("  | {}\n", l));
        }
        s.push('\n');
    }
    s.push_str(&crate::tf!("✓ サーバーが起動しました: {}\n", "✓ The server started: {}\n", url));
    s.push_str(crate::tr!("  （この Mac の 127.0.0.1 だけに公開しています。ブラウザは、自動では開きません）\n", "  (published only on this Mac's 127.0.0.1. The browser is not opened automatically)\n"));
    s.push_str(&crate::tf!("  止める: Enter か Ctrl-C（上限 {} 秒）\n", "  To stop: Enter or Ctrl-C (limit {} s)\n", max_secs));
    s
}

/// 端末で、サーバーの起動を知らせ、止める理由が出るまで待つ（Enter・Ctrl-C・上限・応答が続けて無い）
fn tty_hold(url: &str, log: &str, alive: &dyn Fn() -> bool, max: std::time::Duration, interrupt: &std::sync::atomic::AtomicBool) -> StopReason {
    use std::sync::atomic::Ordering;
    print!("{}", ready_message(url, log, max.as_secs()));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let _ = tx.send(());
    });
    let t0 = std::time::Instant::now();
    let mut misses = 0;
    loop {
        if rx.recv_timeout(std::time::Duration::from_millis(500)).is_ok() || interrupt.load(Ordering::SeqCst) {
            return StopReason::User;
        }
        if let Some(why) = hold_step(&mut misses, alive(), t0.elapsed(), max) {
            return why;
        }
    }
}

fn prepare_for_item(db: &TryDb, item_id: i64, picks: &[usize]) -> Result<crate::trial::run::Prepared> {
    let ip = plan_for_item(db, item_id)?;
    let (row, ev) = (ip.row, ip.ev);
    let item = db.get_item(item_id)?.ok_or_else(|| anyhow!("{}", crate::tf!("品目 {} がありません", "There is no item {}", item_id)))?;
    let mut prepared = prepare(item_id, Some(row.id), &ip.plan, picks)?.with_repo_clone(&item.repo);
    if ev.injection.level != crate::trial::eval::InjectionLevel::None {
        prepared.warnings.push(crate::tf!("評価で、injection の疑い: {}。評価が歪められている可能性があります。コマンドは、必ず自分の目で確かめてください", "The evaluation suspects injection: {}. It may be distorted. Be sure to check the commands yourself",
            ev.injection.level.as_str()
        ));
    }
    Ok(prepared)
}

/// 見本の実行の準備。`picks` は、見本の実行に使うインストールの候補 1 つ
fn prepare_sample(db: &TryDb, item_id: i64, picks: &[usize]) -> Result<crate::trial::run::Prepared> {
    let (sp, root) = sample_plan_and_root(db, item_id)?;
    if picks != [sp.install_index] {
        bail!("{}", crate::tf!("見本の実行で使う入れ方は、番号 {} です", "The sample run installs with entry number {}", sp.install_index));
    }
    Ok(prepare_for_item(db, item_id, picks)?.with_sample(&sp, root))
}

fn sample_plan_and_root(db: &TryDb, item_id: i64) -> Result<(super::sample::SamplePlan, PathBuf)> {
    let ip = plan_for_item(db, item_id)?;
    let latest = db.latest_fetch(item_id)?;
    let (fetch, _) = fetch_used_for_report(db, &latest, &Some(ip.row.clone()))?;
    let files = match &fetch {
        Some(f) => db.fetch_files(f.id)?,
        None => vec![],
    };
    let sp = super::sample::sample_plan(&ip.ev, ip.row.schema_version, &files, &ip.plan).map_err(|why| anyhow!("{}", crate::tf!("見本では試せません: {}", "Can't try with a sample: {}", why)))?;
    let db_path = db.file_path().ok_or_else(|| anyhow!("{}", crate::tr!("記録の置き場が分かりません", "Could not tell where the records are")))?;
    let root = std::path::absolute(&db_path)?.with_file_name("sample-runs");
    Ok((sp, root))
}

pub fn cmd_run_sample(db: &TryDb, item_id: i64, picks: &[usize], allow: &[Tool], iso: &dyn Isolation, limits: &RunLimits, confirm: &dyn Fn(&str) -> Result<bool>) -> Result<RunReport> {
    let prepared = prepare_sample(db, item_id, picks)?.with_egress(allow);
    execute(db, iso, &prepared, limits, confirm)
}

/// 端末に出す、見本の実行の結果。合否は付けない
pub fn render_sample_result(db: &TryDb, run_id: i64) -> Result<String> {
    let mut s = String::new();
    for c in db.list_run_commands(run_id)? {
        s.push_str(&crate::tf!("  {}. 終了コード {}\n", "  {}. exit code {}\n", c.seq + 1, c.exit_code.map_or("-".to_string(), |x| x.to_string())));
    }
    if let Some(c) = db.list_run_commands(run_id)?.last() {
        if !c.stdout_tail.trim().is_empty() {
            s.push_str(crate::tr!("最後のコマンドの出力（末尾）:\n", "Output of the last command (tail):\n"));
            for line in sanitize_for_terminal(&crate::trial::run::tail_chars(&c.stdout_tail, 1500)).lines() {
                s.push_str(&format!("  | {}\n", line));
            }
        }
    }
    let Some(json) = db.sample_record(run_id)? else { return Ok(s) };
    let r: super::sample::SampleRecord = serde_json::from_str(&json)?;
    if let Some(e) = &r.copy_error {
        s.push_str(&crate::tf!("出力を写せませんでした（できたかどうかは、分かりません）: {}\n", "Could not copy the output (whether anything was produced is unknown): {}\n", sanitize_for_terminal(e)));
        return Ok(s);
    }
    s.push_str(&crate::tf!("できたファイル（{} 件）: {}\n", "Files produced ({}): {}\n", r.files.len(), r.dir));
    for f in &r.files {
        s.push_str(&format!("  - {} ({} bytes)\n", sanitize_for_terminal(&f.name), f.bytes));
        if let Some(t) = super::sample::text_preview(std::path::Path::new(&r.dir), &f.name, 1500) {
            for line in sanitize_for_terminal(&t).lines() {
                s.push_str(&format!("      | {}\n", line));
            }
        }
    }
    if !r.skipped.is_empty() {
        s.push_str(&crate::tf!("写さなかったもの: {}\n", "Not copied: {}\n", sanitize_for_terminal(&r.skipped.join(", "))));
    }
    Ok(s)
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_run_serve(
    db: &TryDb,
    item_id: i64,
    picks: &[usize],
    allow: &[Tool],
    container_port: u16,
    extra: &[String],
    iso: &dyn Isolation,
    limits: &RunLimits,
    confirm: &dyn Fn(&str) -> Result<bool>,
    hooks: &ServeHooks,
) -> Result<RunReport> {
    let host_port = pick_host_port(container_port)?;
    let prepared = prepare_for_item(db, item_id, picks)?.with_serve(ServeOpts { host_port, container_port }, extra)?.with_egress(allow);
    execute_with(db, iso, &prepared, limits, confirm, Some(hooks))
}

pub fn cmd_run(
    db: &TryDb,
    item_id: i64,
    picks: &[usize],
    allow: &[Tool],
    iso: &dyn Isolation,
    limits: &RunLimits,
    confirm: &dyn Fn(&str) -> Result<bool>,
) -> Result<RunReport> {
    let prepared = prepare_for_item(db, item_id, picks)?.with_egress(allow);
    execute(db, iso, &prepared, limits, confirm)
}

fn resolve_session(db: &TryDb, session: Option<i64>) -> Result<i64> {
    match session {
        Some(id) => {
            if !db.session_exists(id)? {
                bail!("{}", crate::tf!("セッション {} がありません（`mrtrial list` で確認）", "There is no session {} (see `mrtrial list`)", id));
            }
            Ok(id)
        }
        None => db
            .latest_session_id()?
            .ok_or_else(|| anyhow!("{}", crate::tr!("セッションがありません。先に `mrtrial add <URL>` で登録してください", "There is no session. Register with `mrtrial add <URL>` first"))),
    }
}

fn cmd_remove(db: &TryDb, item_id: i64) -> Result<()> {
    let Some(item) = db.get_item(item_id)? else {
        bail!("{}", crate::tf!("品目 {} がありません（`mrtrial list` で確認）", "There is no item {} (see `mrtrial list`)", item_id));
    };
    if db.remove_item(item_id)? {
        println!("{}", crate::tf!("[{}] {} を一覧から外しました（記録は残っています。同じ URL をもう一度登録すると戻ります）", "[{}] {} removed from the list (the record is kept; adding the same URL again restores it)", item.id, item.repo));
    } else {
        println!("{}", crate::tf!("[{}] {} は、すでに外してあります", "[{}] {} is already removed", item.id, item.repo));
    }
    Ok(())
}

/// 登録した 1 件
struct AddedItem {
    item_id: i64,
    repo: String,
    /// new（新しく登録）/ existing（登録済みのものを使う）/ restored（外してあったものを戻した）
    kind: &'static str,
    session_id: i64,
}

struct AddOutcome {
    /// 使った（作った）セッション。登録できるものが 1 つも無いときは、None
    session_id: Option<i64>,
    added: Vec<AddedItem>,
    /// 登録できなかった入力と、その理由
    rejected: Vec<(String, String)>,
}

/// 登録の本体。`session` を指定したとき（窓）は、**同じリポジトリを、全セッションをまたいで探す**:
/// 登録済みなら、それを使う（二重の行を作らない）／外してあれば、戻す（取得・評価の記録が、戻る）。
fn add_items(db: &TryDb, urls: &[String], note: &str, session: Option<i64>) -> Result<AddOutcome> {
    let mut valid = Vec::new();
    let mut rejected = Vec::new();
    for u in urls {
        match parse_github_url(u) {
            Ok(r) => valid.push(r),
            Err(e) => rejected.push((u.clone(), e.to_string())),
        }
    }
    if valid.is_empty() {
        return Ok(AddOutcome { session_id: session, added: vec![], rejected });
    }
    let sid = match session {
        Some(id) => {
            if !db.session_exists(id)? {
                bail!("{}", crate::tf!("セッション {} がありません（`mrtrial list` で確認）", "There is no session {} (see `mrtrial list`)", id));
            }
            id
        }
        None => db.create_session(note)?,
    };
    let mut added = Vec::new();
    for r in &valid {
        let repo = r.full_name();
        if session.is_some() {
            if let Some((it, removed)) = db.find_item_by_repo(&repo)? {
                if removed {
                    db.restore_item(it.id)?;
                }
                added.push(AddedItem { item_id: it.id, repo, kind: if removed { "restored" } else { "existing" }, session_id: it.session_id });
                continue;
            }
        }
        let (id, is_new) = db.add_item(sid, &r.canonical_url(), &repo)?;
        added.push(AddedItem { item_id: id, repo, kind: if is_new { "new" } else { "existing" }, session_id: sid });
    }
    Ok(AddOutcome { session_id: Some(sid), added, rejected })
}

fn add_outcome_json(o: &AddOutcome) -> Result<String> {
    Ok(serde_json::to_string_pretty(&serde_json::json!({
        "session_id": o.session_id,
        "added": o.added.iter().map(|a| serde_json::json!({"item_id": a.item_id, "repo": a.repo, "kind": a.kind, "session_id": a.session_id})).collect::<Vec<_>>(),
        "rejected": o.rejected.iter().map(|(i, r)| serde_json::json!({"input": i, "reason": r})).collect::<Vec<_>>(),
    }))? + "\n")
}

fn cmd_add(db: &TryDb, urls: &[String], note: &str, session: Option<i64>) -> Result<()> {
    let out = add_items(db, urls, note, session)?;
    for (_, reason) in &out.rejected {
        eprintln!("{}", crate::tf!("✗ 登録しません: {}", "✗ Not registered: {}", reason));
    }
    let Some(sid) = out.session_id.filter(|_| !out.added.is_empty()) else {
        bail!("{}", crate::tr!("登録できる URL がありません", "No URL could be registered"));
    };
    match session {
        Some(id) => println!("{}", crate::tf!("セッション {} に追加します。", "Adding to session {}.", id)),
        None => println!("{}", crate::tf!("セッション {} を作りました。", "Created session {}.", sid)),
    }
    for a in &out.added {
        match a.kind {
            "new" => println!("  ✓ [{}] {}", a.item_id, a.repo),
            "restored" => println!("{}", crate::tf!("  ↺ [{}] {}（外してあったものを、戻しました）", "  ↺ [{}] {} (restored)", a.item_id, a.repo)),
            _ => println!("{}", crate::tf!("  - [{}] {}（登録済みのものを使います）", "  - [{}] {} (already registered; using it)", a.item_id, a.repo)),
        }
    }
    if !out.rejected.is_empty() {
        println!("{}", crate::tf!("（{} 件は、URL の形が不正で、登録していません）", " ({} not registered: invalid URL)", out.rejected.len()));
    }
    println!("{}", crate::tf!("次: mrtrial fetch {}", "Next: mrtrial fetch {}", sid));
    Ok(())
}

/// 一読の取得（今までの `fetch`）。試験用の短い形
#[cfg(test)]
fn cmd_fetch(db: &TryDb, http: &dyn HttpGet, session: Option<i64>, again: bool, only: Option<i64>, readme_lang: Option<String>) -> Result<()> {
    cmd_fetch_at(db, http, session, again, false, only, readme_lang, 1)
}

/// 取得する。`depth` が 2 のときは、精査の上限（`Limits::depth2()`）で取り、一読の取得とは別に残す
fn cmd_fetch_at(db: &TryDb, http: &dyn HttpGet, session: Option<i64>, again: bool, if_changed: bool, only: Option<i64>, readme_lang: Option<String>, depth: i64) -> Result<()> {
    let sid = resolve_session(db, session)?;
    let mut items = db.list_items(sid)?;
    if let Some(id) = only {
        items.retain(|i| i.id == id);
        if items.is_empty() {
            bail!("{}", crate::tf!("品目 {} が、セッション {} にありません", "Item {} is not in session {}", id, sid));
        }
    }
    let limits = Limits { readme_lang, ..if depth >= 2 { Limits::depth2() } else { Limits::default() } };
    let mut failed = 0;
    let mut done = 0;
    for item in items {
        if if_changed {
            if let Some(f) = db.latest_fetch_at_depth(item.id, depth)?.filter(|f| !f.meta.incomplete) {
                // 調べられないときは、古いファイルで先へ進まず、失敗にする
                match parse_github_url(&item.url).and_then(|r| super::github::head_sha(http, &r)) {
                    Ok(sha) if sha == f.ref_sha => {
                        println!("{}", crate::tf!("  - [{}] {}（変わっていないので、保存済みのファイルを使う）", "  - [{}] {} (unchanged; using the saved files)", item.id, item.repo));
                        continue;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("  ✗ [{}] {}: {}", item.id, item.repo, e);
                        failed += 1;
                        continue;
                    }
                }
            }
        } else if depth >= 2 {
            if !again && db.latest_fetch_at_depth(item.id, 2)?.is_some() {
                println!("{}", crate::tf!("  - [{}] {}（精査の取得は済み。取り直すなら --again）", "  - [{}] {} (already fetched for Scrutiny. Use --again to fetch again)", item.id, item.repo));
                continue;
            }
        } else if item.status != "registered" && item.status != "fetch_failed" && !again && db.latest_fetch_at_depth(item.id, 1)?.is_some() {
            println!("{}", crate::tf!("  - [{}] {}（{}。取り直すなら --again）", "  - [{}] {} ({}. Use --again to fetch again)", item.id, item.repo, item.status));
            continue;
        }
        let repo = parse_github_url(&item.url)?;
        println!("{}", crate::tf!("  … [{}] {} を取得中", "  … [{}] {} fetching", item.id, item.repo));
        match fetch_repo(http, &repo, &limits) {
            Ok(r) => {
                db.save_fetch_with(item.id, &r, depth >= 2)?;
                println!(
                    "{}", crate::tf!("  ✓ [{}] {}  commit {}  読んだ: {} 件 / {} バイト{}", "  ✓ [{}] {}  commit {}  read: {} files / {} bytes{}",
                    item.id,
                    item.repo,
                    &r.ref_sha[..12.min(r.ref_sha.len())],
                    r.files.len(),
                    r.total_bytes(),
                    if r.truncated { crate::tr!("  ※上限で一部を読んでいません", "  * some were not read because of limits") } else { "" }));
                for s in &r.skipped {
                    println!("{}", crate::tf!("      読まなかった: {}（{}）", "      not read: {} ({})", s.path, s.reason));
                }
                done += 1;
            }
            Err(e) => {
                // 精査の取得の失敗は、すでに取得か評価がある品目の状態を下げない（成功のときと同じ扱い）。まだ 1 度も取得できていない品目だけ、取得失敗にする
                if depth < 2 || db.latest_fetch(item.id)?.is_none() {
                    db.set_item_status(item.id, "fetch_failed")?;
                }
                eprintln!("  ✗ [{}] {}: {}", item.id, item.repo, e);
                failed += 1;
            }
        }
    }
    println!("{}", crate::tf!("取得: {} 件成功 / {} 件失敗", "Fetch: {} succeeded / {} failed", done, failed));
    if failed > 0 {
        bail!("{}", crate::tf!("{} 件の取得に失敗しました", "{} fetches failed", failed));
    }
    if depth >= 2 {
        println!("{}", crate::tf!("次: mrtrial eval {} --depth 2 --dry-run", "Next: mrtrial eval {} --depth 2 --dry-run", sid));
    } else {
        println!("{}", crate::tf!("次: mrtrial eval {} --dry-run", "Next: mrtrial eval {} --dry-run", sid));
    }
    Ok(())
}

/// 評価の対象を決める。`depth` は評価の深さ（1＝一読、2＝精査）。その深さに合う、最新の取得を使う（精査の取得が無い品目は、取得が無いものとして返す）
pub fn plan_eval(db: &TryDb, session_id: i64, depth: i64) -> Result<(Vec<EvalTarget>, Vec<ItemRow>)> {
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mut targets = Vec::new();
    let mut not_fetched = Vec::new();
    for item in db.list_items(session_id)? {
        let Some(f) = db.latest_fetch_at_depth(item.id, depth)? else {
            not_fetched.push(item);
            continue;
        };
        let files = super::github::for_evaluation(&db.fetch_files(f.id)?);
        let prompt = build_prompt(
            &PromptInput {
                depth,
                repo: &item.repo,
                ref_sha: &f.ref_sha,
                description: f.description.as_deref(),
                license: f.license.as_deref(),
                files: &files,
                listing: &f.meta.listing,
                listing_total: f.meta.listing_total,
                truncated: f.truncated,
            },
            seed,
        );
        // 区切りは毎回変わるので、同一性の目印は、区切りを除いた本文から作る
        let stable: String = prompt
            .lines()
            .filter(|l| !l.contains("UNTRUSTED-"))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt_hash = fnv1a_hex(&stable);
        targets.push(EvalTarget { item, fetch_id: f.id, prompt, prompt_hash, depth });
    }
    Ok((targets, not_fetched))
}

/// `eval` の指定。
pub struct EvalOpts {
    pub session: Option<i64>,
    /// この品目だけを評価する
    pub item: Option<i64>,
    pub dry_run: bool,
    /// 評価の予定だけを出す（プロンプトも出さない・LLM も呼ばない）
    pub summary_only: bool,
    pub yes: bool,
    pub model: Option<String>,
    pub max_budget_usd: Option<f64>,
    pub program: String,
    pub timeout_secs: u64,
    /// 評価の深さ（1＝一読、2＝精査。2 は、先に `fetch --depth 2` で取っておく）
    pub depth: i64,
    /// 環境に API キーがあるか
    pub has_api_key: bool,
}

/// 端末で、y / N を聞く。端末でなければ、聞けないのでエラー（`--yes` を付ける）。
fn tty_confirm(message: &str) -> Result<bool> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        bail!("{}", crate::tr!("確認が必要です。端末で実行するか、--yes を付けてください（何も送っていません）", "Confirmation is needed. Run it in a terminal or add --yes (nothing was sent)"));
    }
    eprint!("{}", message);
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

pub async fn cmd_eval(db: &TryDb, o: &EvalOpts, confirm: &dyn Fn(&str) -> Result<bool>) -> Result<()> {
    let sid = resolve_session(db, o.session)?;
    let (mut targets, mut not_fetched) = plan_eval(db, sid, o.depth)?;
    if let Some(id) = o.item {
        targets.retain(|t| t.item.id == id);
        not_fetched.retain(|i| i.id == id);
        if targets.is_empty() && not_fetched.is_empty() {
            bail!("{}", crate::tf!("品目 {} が、セッション {} にありません", "Item {} is not in session {}", id, sid));
        }
        if targets.is_empty() {
            bail!("{}", if o.depth >= 2 {
                crate::tf!("品目 {} は、精査用の取得がありません。先に `mrtrial fetch --depth 2` を実行してください（何も送っていません）", "Item {} has no fetch for Scrutiny. Run `mrtrial fetch --depth 2` first (nothing was sent)", id)
            } else {
                crate::tf!("品目 {} は、まだ取得していません。先に取得してください（何も送っていません）", "Item {} is not fetched yet. Fetch it first (nothing was sent)", id)
            });
        }
    }
    for it in &not_fetched {
        if o.depth >= 2 {
            eprintln!("{}", crate::tf!("  - [{}] {}: 精査用の取得が無いため、対象外（先に mrtrial fetch --depth 2）", "  - [{}] {}: no fetch for Scrutiny, so skipped (run mrtrial fetch --depth 2 first)", it.id, it.repo));
        } else {
            eprintln!("{}", crate::tf!("  - [{}] {}: 未取得のため、対象外（先に mrtrial fetch）", "  - [{}] {}: not fetched, so skipped (run mrtrial fetch first)", it.id, it.repo));
        }
    }
    if targets.is_empty() {
        bail!("{}", if o.depth >= 2 {
            crate::tr!("評価できる品目がありません（精査用の取得がありません。先に `mrtrial fetch --depth 2`）", "Nothing to evaluate (nothing was fetched for Scrutiny; run `mrtrial fetch --depth 2` first)")
        } else {
            crate::tr!("評価できる品目がありません（取得済みのものがありません）", "Nothing to evaluate (nothing has been fetched)")
        });
    }
    let total: usize = targets.iter().map(|t| t.prompt.len()).sum();
    println!("{}", crate::tf!("【評価の予定】セッション {}", "[Evaluation plan] session {}", sid));
    println!("{}", crate::tf!("  対象: {} 件（1 件ずつ、順に評価）", "  Targets: {} (evaluated one at a time)", targets.len()));
    for t in &targets {
        println!("{}", crate::tf!("    [{}] {}  プロンプト {} バイト", "    [{}] {}  prompt {} bytes", t.item.id, t.item.repo, t.prompt.len()));
    }
    println!("{}", crate::tf!("  送る量の合計: {} バイト", "  Total to send: {} bytes", total));
    println!("{}", crate::tf!("  モデル: {}", "  Model: {}", o.model.as_deref().unwrap_or(crate::tr!("（未指定）", "(not set)"))));
    match o.max_budget_usd {
        Some(b) => println!("{}", crate::tf!("  1 回の上限額: {} USD", "  Limit per call: {} USD", b)),
        None => println!("{}", crate::tr!("  1 回の上限額: （未指定）", "  Limit per call: (not set)")),
    }
    println!("{}", crate::tr!("  認証: API キー（ANTHROPIC_API_KEY）", "  Auth: API key (ANTHROPIC_API_KEY)"));
    println!("{}", crate::tr!("  渡すもの: 取得したテキストだけ（道具・設定・秘密・ネットワークは、渡さない）", "  Passed: only the fetched text (no tools, settings, secrets or network)"));
    println!("{}", crate::tr!("  費用の見込み: 未計測（モデルと入力量で変わる）", "  Expected cost: not measured (depends on model and input size)"));
    if o.depth >= 2 {
        println!("{}", crate::tr!("  評価の深さ: 2（一読 ＋ 設定・説明のファイルの必須読み。コードは読まない・実行しない）", "  Depth: 2 (Glance plus required reading of settings and description files; code is neither read nor run)"));
    }
    println!("{}", crate::tf!("  評価スキーマの版: {}", "  Evaluation schema version: {}", schema_version_for(o.depth)));
    if o.summary_only {
        println!("{}", crate::tr!("\n（LLM は呼んでいません）", "\n(The LLM was not called)"));
        return Ok(());
    }
    if o.dry_run {
        for t in &targets {
            println!("{}", crate::tf!("\n===== [{}] {}（hash {}）=====", "\n===== [{}] {} (hash {}) =====", t.item.id, t.item.repo, t.prompt_hash));
            println!("{}", t.prompt);
        }
        println!("{}", crate::tr!("\n（--dry-run: LLM は呼んでいません）", "\n(--dry-run: the LLM was not called)"));
        return Ok(());
    }
    require_api_key(o.has_api_key)?;
    if !o.yes && !confirm(crate::tr!("上の内容で、LLM（claude）を呼びます。続けますか？ [y/N] ", "This calls the LLM (claude) as above. Continue? [y/N] "))? {
        bail!("{}", crate::tr!("中止しました（何も送っていません）", "Cancelled (nothing was sent)"));
    }
    let cfg = EvalConfig {
        program: o.program.clone(),
        model: o.model.clone(),
        max_budget_usd: o.max_budget_usd,
        timeout: std::time::Duration::from_secs(o.timeout_secs),
    };
    let mut failed = 0;
    for t in &targets {
        println!("{}", crate::tf!("  … [{}] {} を評価中（最大 {} 秒）", "  … [{}] {} evaluating (up to {} s)", t.item.id, t.item.repo, o.timeout_secs));
        let out = run_eval(db, t, &cfg).await?;
        if out.ok {
            println!(
                "{}", crate::tf!("  ✓ [{}] {}  版 {}  injection: {}  費用: {}  引用を確認できなかった項目: {} 件", "  ✓ [{}] {}  version {}  injection: {}  cost: {}  quotes not verified: {}",
                t.item.id,
                t.item.repo,
                out.version.unwrap_or(0),
                out.injection_level.as_deref().unwrap_or("-"),
                out.cost_usd.map(|c| format!("{} USD", c)).unwrap_or_else(|| crate::tr!("（不明）", "(unknown)").to_string()),
                out.quote_failures));
        } else {
            failed += 1;
            eprintln!(
                "{}", crate::tf!("  ✗ [{}] {}: {}（失敗も履歴に残しました）", "  ✗ [{}] {}: {} (the failure is also kept in the history)",
                t.item.id,
                t.item.repo,
                out.error.as_deref().unwrap_or("")));
        }
    }
    println!("{}", crate::tf!("評価: {} 件成功 / {} 件失敗", "Evaluation: {} succeeded / {} failed", targets.len() - failed, failed));
    if failed > 0 {
        bail!("{}", crate::tf!("{} 件の評価に失敗しました", "{} evaluations failed", failed));
    }
    println!("{}", crate::tf!("次: mrtrial report {}", "Next: mrtrial report {}", sid));
    Ok(())
}

fn status_label(s: &str) -> &str {
    match s {
        "registered" => crate::tr!("登録済み", "Added"),
        "fetched" => crate::tr!("取得済み", "Fetched"),
        "fetch_failed" => crate::tr!("取得に失敗", "Fetch failed"),
        "evaluated" => crate::tr!("評価済み", "Evaluated"),
        other => other,
    }
}

pub fn render_list(db: &TryDb) -> Result<String> {
    let mut s = String::new();
    let sessions = db.list_sessions()?;
    if sessions.is_empty() {
        return Ok(crate::tr!("セッションはありません。`mrtrial add <URL>` で登録してください。\n", "There are no sessions. Register with `mrtrial add <URL>`.\n").to_string());
    }
    for se in sessions {
        writeln!(s, "{}", crate::tf!("セッション {}  {}  {} 件{}", "Session {}  {}  {} items{}", se.id, se.created_at, se.item_count,
            if se.note.is_empty() { String::new() } else { crate::tf!("  「{}」", "  \"{}\"", se.note) }))?;
        for it in db.list_items(se.id)? {
            writeln!(s, "  [{}] {}  {}", it.id, it.repo, status_label(&it.status))?;
        }
    }
    Ok(s)
}

fn describe_eval(e: &EvaluationRow) -> String {
    crate::tf!("版 {}{}  {}  {}  injection: {}{}{}", "version {}{}  {}  {}  injection: {}{}{}",
        e.version,
        if e.depth >= 2 { crate::tr!("（精査）", " (Scrutiny)") } else { "" },
        e.created_at,
        e.model,
        e.injection_level.as_deref().unwrap_or("-"),
        e.cost_usd.map(|c| crate::tf!("  費用 {} USD", "  cost {} USD", c)).unwrap_or_default(),
        if e.ok { String::new() } else { crate::tf!("  失敗: {}", "  failed: {}", e.error.as_deref().unwrap_or("")) }
    )
}

pub fn render_show(db: &TryDb, item_id: i64) -> Result<String> {
    let item = db.get_item(item_id)?.ok_or_else(|| anyhow!("{}", crate::tf!("品目 {} がありません", "There is no item {}", item_id)))?;
    let mut s = String::new();
    writeln!(s, "[{}] {}  {}", item.id, item.repo, status_label(&item.status))?;
    writeln!(s, "  URL: {}", item.url)?;
    match db.latest_fetch(item.id)? {
        None => writeln!(s, "{}", crate::tr!("  取得: まだ", "  Fetch: not yet"))?,
        Some(f) => {
            writeln!(s, "{}", crate::tf!("  取得: {}  commit {}  ブランチ {}", "  Fetch: {}  commit {}  branch {}", f.fetched_at, f.ref_sha, f.default_branch))?;
            if let Some(d) = &f.description {
                writeln!(s, "{}", crate::tf!("  説明: {}", "  Description: {}", d))?;
            }
            writeln!(s, "{}", crate::tf!("  ライセンス: {}", "  License: {}", f.license.as_deref().unwrap_or(crate::tr!("（不明）", "(unknown)"))))?;
            writeln!(s, "{}", crate::tf!("  読んだファイル（{} バイト）{}:", "  Files read ({} bytes){}:", f.bytes, if f.truncated { crate::tr!("  ※上限で一部を読んでいない", "  * some were not read because of limits") } else { "" }))?;
            for file in db.fetch_files(f.id)? {
                writeln!(s, "{}", crate::tf!("    {}（{} バイト）", "    {} ({} bytes)", file.path, file.bytes))?;
            }
            for sk in &f.meta.skipped {
                writeln!(s, "{}", crate::tf!("    読まなかった: {}（{}）", "    not read: {} ({})", sk.path, sk.reason))?;
            }
            if f.meta.tree_truncated {
                writeln!(s, "{}", crate::tr!("  ※ GitHub 側で、ファイル一覧が切り詰められています", "  * GitHub truncated the file list"))?;
            }
        }
    }
    match db.main_evaluation(item.id)? {
        None => writeln!(s, "{}", crate::tr!("  評価: まだ", "  Evaluation: not yet"))?,
        Some(e) => writeln!(s, "{}", crate::tf!("  評価: {}", "  Evaluation: {}", describe_eval(&e)))?,
    }
    Ok(s)
}

pub fn render_history(db: &TryDb, repo: &str) -> Result<String> {
    let h = db.history(repo)?;
    if h.is_empty() {
        return Ok(crate::tf!("{} の評価の履歴はありません。\n", "There is no evaluation history for {}.\n", repo));
    }
    let mut s = String::new();
    writeln!(s, "{}", crate::tf!("{} の評価の履歴（新しい順）", "Evaluation history of {} (newest first)", repo))?;
    for (session_id, e) in h {
        writeln!(s, "{}", crate::tf!("  セッション {}  品目 {}  {}", "  session {}  item {}  {}", session_id, e.item_id, describe_eval(&e)))?;
    }
    Ok(s)
}

/// レポート（Markdown）に書く、外から来た文章（README・LLM の出力）。画像・リンク・HTML・自動リンクにならないようにする
fn md_text(text: &str) -> String {
    let one_line = sanitize_for_terminal(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    let mut out = String::with_capacity(one_line.len());
    for c in one_line.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' | '`' | '*' | '[' | ']' | '!' | '|' | '#' | '~' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    // 素の URL は、表示の側で自動的にリンクになるので、切っておく（見た目は変わらない）
    out.replace("://", "&#58;//").replace("www.", "www&#46;")
}

/// コマンドを md で見せる。1 行でバッククォートを含まなければインラインコード、
/// それ以外（複数行・バッククォートを含む）は、囲みコードブロック（囲みは、中身の最長のバッククォート列より長くする）。
/// `indent` は、リストの中に置くときの字下げ。
fn md_code(text: &str, indent: &str) -> String {
    let text = text.trim_matches('\n');
    if !text.contains('\n') && !text.contains('`') {
        return format!("{}`{}`", indent, text);
    }
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    let mut out = format!("{}{}", indent, fence);
    for line in text.lines() {
        out.push('\n');
        out.push_str(indent);
        out.push_str(line);
    }
    out.push('\n');
    out.push_str(indent);
    out.push_str(&fence);
    out
}

/// 実行計画の検査の表示。何も実行しない。
pub fn render_plan(db: &TryDb, session_id: i64) -> Result<String> {
    let items = db.list_items(session_id)?;
    let mut s = String::new();
    writeln!(s, "{}", crate::tf!("# 実行計画の検査（セッション {}）\n", "# Plan check (session {})\n", session_id))?;
    writeln!(s, "{}", crate::tr!("※ 検査は、情報提供と、うっかりを防ぐ程度です。許可リストの中の悪意のあるパッケージは、止められません。止めるのは、隔離と承認です（承認は、まだありません）。実行はしません。\n", "* The check is informational and only prevents accidents. It can't stop a malicious package on the allow list. Isolation and your approval do that. Nothing is run.\n"))?;
    let mut any = false;
    for it in &items {
        let latest = db.latest_fetch(it.id)?;
        let row = db.main_ok_evaluation(it.id)?;
        let Some(row) = row else {
            writeln!(s, "{}", crate::tf!("## [{}] {}\n\n- 評価がありません（`mrtrial eval`）\n", "## [{}] {}\n\n- No evaluation (`mrtrial eval`)\n", it.id, it.repo))?;
            continue;
        };
        let (fetch, _) = fetch_used_for_report(db, &latest, &Some(row.clone()))?;
        let files = match &fetch {
            Some(f) => db.fetch_files(f.id)?,
            None => vec![],
        };
        let ev = match parse_evaluation(row.result_json.as_deref().unwrap_or("")) {
            Ok(e) => e,
            Err(e) => {
                writeln!(s, "{}", crate::tf!("## [{}] {}\n\n- 保存された評価を読めません: {}\n", "## [{}] {}\n\n- Could not read the saved evaluation: {}\n", it.id, it.repo, e))?;
                continue;
            }
        };
        any = true;
        writeln!(s, "{}", crate::tf!("## [{}] {}（評価 版 {}）\n", "## [{}] {} (evaluation v{})\n", it.id, it.repo, row.version))?;
        if ev.injection.level != crate::trial::eval::InjectionLevel::None {
            writeln!(s, "{}", crate::tf!("- ⚠ injection の疑い: {}。この計画の元の評価が、歪められている可能性があります。**コマンドは、必ず自分の目で確かめてください**", "- ⚠ injection suspected: {}. The evaluation this plan comes from may be distorted. **Be sure to check the commands yourself**", ev.injection.level.as_str()))?;
        }
        let plan = plan_evaluation(&ev, &files);
        if plan.is_empty() {
            writeln!(s, "{}", crate::tr!("- 入れ方の候補がありません", "- No install candidates"))?;
        }
        for e in &plan {
            let mark = match e.status {
                Status::Runnable => "○",
                Status::Caution => "△",
                Status::Unsupported => "－",
                Status::Denied => "×",
            };
            writeln!(s, "{}", crate::tf!("- {} **{}** #{}（{}・{}）", "- {} **{}** #{} ({}, {})", mark, e.status.label(), e.index, e.method, e.source))?;
            writeln!(s, "{}", md_code(&e.command, "  "))?;
            for r in &e.reasons {
                writeln!(s, "  - {}", r)?;
            }
            for n in &e.notes {
                writeln!(s, "{}", crate::tf!("  - 参考: {}", "  - note: {}", n))?;
            }
        }
        let runnable = plan.iter().filter(|e| matches!(e.status, Status::Runnable | Status::Caution)).count();
        writeln!(s, "{}", crate::tf!("\n実行できる候補: {} / {} 件\n", "\nCan run: {} of {}\n", runnable, plan.len()))?;
    }
    if !any {
        writeln!(s, "{}", crate::tr!("検査できる評価が、まだありません。", "There is no evaluation to check yet."))?;
    }
    Ok(s)
}

/// シェルの単一引用符で、安全に包む（`'` は `'\''` に）
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// 端末で承認して実行する、起動用の .command を作る（権限 0700・自分で消える）。古い（1 日より前の）ものは、ここで片付ける。
/// 何も実行しない。承認は、このファイルを開いた端末の中で、`try run` が求める（端末でしか通らない）。
pub fn write_launch_script(dir: &std::path::Path, exe: &std::path::Path, db: Option<&std::path::Path>, item_id: i64, picks: &[usize]) -> Result<PathBuf> {
    write_launch_script_serve(dir, exe, db, item_id, picks, None)
}

pub fn write_launch_script_serve(dir: &std::path::Path, exe: &std::path::Path, db: Option<&std::path::Path>, item_id: i64, picks: &[usize], serve: Option<&LaunchServe>) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if picks.is_empty() {
        bail!("{}", crate::tr!("実行するコマンドの番号が、ありません", "No command numbers to run"));
    }
    std::fs::create_dir_all(dir)?;
    // 古いものの片付け（自分で消えなかったもの）
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("mrtrial-run-") && name.ends_with(".command") {
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map_or(false, |d| d.as_secs() > 86_400);
                if old {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let picks_s = picks.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let mut cmd = sh_quote(&exe.to_string_lossy());
    if let Some(d) = db {
        cmd.push_str(&format!(" --db {}", sh_quote(&d.to_string_lossy())));
    }
    cmd.push_str(&format!(" run {} --pick {}", item_id, picks_s));
    if let Some(s) = serve {
        cmd.push_str(&format!(" --serve {}", s.port));
        if !s.args.trim().is_empty() {
            // 窓で入力された文字列は、1 つの引数として、引用して渡す（シェルに解釈させない）
            cmd.push_str(&format!(" --serve-args {}", sh_quote(s.args.trim())));
        }
    }
    // 開いた端末には窓の環境が無いので、言語を書いて渡す
    let body = format!(
        "#!/bin/zsh\n# {note}\nexport MRTRIAL_LANG={lang}\nprintf '\\033[H\\033[2J\\033[3J'\n{cmd}\ncode=$?\necho\necho \"{done}\"\nrm -f -- \"$0\"\n",
        note = crate::tr!(
            "MrTrial: 隔離での実行（承認は、この端末で行います。y と答えたときだけ、実行します）",
            "MrTrial: run in isolation (you approve in this terminal; it runs only if you answer y)"
        ),
        lang = crate::tr!("ja", "en"),
        done = crate::tr!("終了しました（終了コード $code）。この画面は、閉じてかまいません。", "Finished (exit code $code). You can close this window."),
    );
    let path = dir.join(format!("mrtrial-run-{}-{}.command", item_id, nanos));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        f.write_all(body.as_bytes())?;
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

/// 評価の要約（一覧用）。評価がないときは null。保存された評価が読めないときは、`problem` に理由を入れる
/// （「未評価」に見えて、壊れていることに気づけない、を避ける）
fn eval_summary_fields(row: Option<&EvaluationRow>) -> serde_json::Value {
    let mut v = serde_json::json!({"evaluated": false, "version": null, "kind": null, "summary": null, "injection_level": null, "problem": null});
    if let Some(row) = row {
        match parse_evaluation(row.result_json.as_deref().unwrap_or("")) {
            Ok(ev) => {
                v = serde_json::json!({
                    "evaluated": true, "version": row.version, "kind": kind_label(ev.kind),
                    "summary": ev.summary, "injection_level": ev.injection.level.as_str(), "problem": null,
                });
            }
            Err(e) => v["problem"] = serde_json::json!(crate::tf!("保存された評価を読めません（版 {}）: {}", "Could not read the saved evaluation (version {}): {}", row.version, e)),
        }
    }
    v
}

/// 窓の一覧: 外していない品目を、全セッションをまたいで、新しい順に。`latest_session_id` は、窓が「登録」で足す先
pub fn render_items_json(db: &TryDb) -> Result<String> {
    let mut items = Vec::new();
    let evals = db.main_ok_evaluations()?; // 全品目分を、1 回の問い合わせで
    for it in db.list_all_items()? {
        let mut o = serde_json::json!({
            "item_id": it.id, "session_id": it.session_id, "repo": it.repo, "url": it.url,
            "status": it.status, "created_at": it.created_at,
        });
        if let (Some(dst), Some(src)) = (o.as_object_mut(), eval_summary_fields(evals.get(&it.id)).as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        // 一覧の行の「入る／動く」は、実行の記録から決める（新しい順）
        let mut marks = Vec::new();
        for id in db.list_runs(it.id)?.into_iter().rev() {
            if let Some(r) = db.get_run(id)? {
                marks.push(serde_json::json!({"id": r.id, "mode": r.mode, "status": r.status, "ready_ms": r.ready_ms}));
            }
        }
        o["runs"] = serde_json::Value::Array(marks);
        items.push(o);
    }
    Ok(serde_json::to_string_pretty(&serde_json::json!({"latest_session_id": db.latest_session_id()?, "items": items}))? + "\n")
}

/// 窓の詳細: 1 件の、取得・評価・入れ方の検査・評価の履歴
/// 窓に出す、表示用の文字列。制御文字を見える形にして（DB の記録は、生のまま）、末尾だけにする
fn shown(s: &str) -> String {
    sanitize_for_terminal(&crate::trial::run::tail_chars(s, 1500))
}

/// 窓の「README」タブに出す、ルート直下の README。日本語版があれば先。
/// 外から来る文章なので、改行とタブ以外の制御文字は、見える形にする
fn readmes_json(files: &[super::github::FetchedFile]) -> Vec<serde_json::Value> {
    let mut found: Vec<(bool, bool, &super::github::FetchedFile)> = files
        .iter()
        .filter_map(|f| {
            let lower = f.path.to_ascii_lowercase();
            if lower.contains('/') || !lower.starts_with("readme") {
                return None;
            }
            let japanese = lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|p| p == "ja" || p == "jp");
            Some((japanese, lower == "readme.md", f))
        })
        .collect();
    // 日本語版 → README.md → その他（同じ順位は、取得した順）
    // 原文と、利用者の言語の 1 件だけなら、利用者の言語を先に。多いとき（古い記録）は、日本語版 → README.md
    if found.len() == 2 {
        found.sort_by_key(|(_, main, _)| *main);
    } else {
        found.sort_by_key(|(japanese, main, _)| (!japanese, !main));
    }
    found
        .into_iter()
        .map(|(japanese, _, f)| {
            serde_json::json!({"path": f.path, "japanese": japanese, "text": sanitize_for_terminal(&f.content.replace("\r\n", "\n"))})
        })
        .collect()
}

/// 翻訳する原文: 最新の取得の `README.md`（無ければ、ルートの README のうち最初のもの）
fn translation_source(db: &TryDb, item_id: i64) -> Result<super::github::FetchedFile> {
    db.get_item(item_id)?.ok_or_else(|| anyhow!("{}", crate::tf!("品目 {} がありません", "There is no item {}", item_id)))?;
    let f = db.latest_fetch(item_id)?.ok_or_else(|| anyhow!("{}", crate::tr!("先に「取得」が要ります", "Fetch it first")))?;
    let roots: Vec<_> = db
        .fetch_files(f.id)?
        .into_iter()
        .filter(|x| !x.path.contains('/') && x.path.to_ascii_lowercase().starts_with("readme"))
        .collect();
    let pos = roots.iter().position(|x| x.path.eq_ignore_ascii_case("readme.md")).unwrap_or(0);
    roots.into_iter().nth(pos).ok_or_else(|| anyhow!("{}", crate::tr!("README が取得されていません", "No README was fetched")))
}

async fn cmd_translate(db: &TryDb, item_id: i64, lang: &str, yes: bool, has_api_key: bool, cfg: &EvalConfig, confirm: &dyn Fn(&str) -> Result<bool>) -> Result<()> {
    let lang = super::translate::check_lang(lang)?;
    let src = translation_source(db, item_id)?;
    let hash = fnv1a_hex(&src.content);
    if db.translations(item_id, &src.path, &hash)?.iter().any(|(l, _)| *l == lang) {
        println!("{}", crate::tr!("保存してある訳を使います（LLM は呼びません）", "Using the saved translation (the LLM is not called)"));
        return Ok(());
    }
    require_api_key(has_api_key)?;
    let model = cfg.model.clone().unwrap_or_else(|| crate::tr!("(既定)", "(default)").to_string());
    println!("{}", crate::tf!("翻訳: {}（{} バイト）→ {} ／ claude ・モデル {} ／ 渡すのは README の本文だけ ／ 費用は未計測", "Translate: {} ({} bytes) → {} / claude, model {} / only the README text is passed / cost not measured", src.path, src.content.len(), lang, model));
    if !yes && !confirm(crate::tr!("LLM を呼びます。よいですか？", "This calls the LLM. OK?"))? {
        bail!("{}", crate::tr!("やめました", "Cancelled"));
    }
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let t = super::translate::translate(cfg, &lang, &src.content, seed).await?;
    db.add_translation(item_id, &src.path, &lang, &hash, &t.text, &model, t.cost_usd)?;
    println!("{}", crate::tf!("✓ 訳を保存しました{}", "✓ Saved the translation{}", t.cost_usd.map(|c| crate::tf!("（報告された費用 {} USD）", " (reported cost {} USD)", c)).unwrap_or_default()));
    Ok(())
}

/// 画面に出す短い箇条書き。件数と 1 件の長さは、こちらで決める（LLM の出力の長さに任せない）
fn short_items(items: &[String], max: usize) -> Vec<String> {
    items
        .iter()
        .map(|s| sanitize_for_terminal(&s.split_whitespace().collect::<Vec<_>>().join(" ")))
        .filter(|s| !s.is_empty())
        .take(max)
        .map(|s| if s.chars().count() > 80 { format!("{}…", s.chars().take(80).collect::<String>()) } else { s })
        .collect()
}

/// 保存してある訳（最新の取得の原文に対するものだけ）
fn translations_json(db: &TryDb, item_id: i64) -> Result<Vec<serde_json::Value>> {
    let Ok(src) = translation_source(db, item_id) else { return Ok(vec![]) };
    Ok(db
        .translations(item_id, &src.path, &fnv1a_hex(&src.content))?
        .into_iter()
        .map(|(lang, text)| serde_json::json!({"path": src.path, "lang": lang, "text": sanitize_for_terminal(&text.replace("\r\n", "\n"))}))
        .collect())
}

/// 窓の検索の結果。登録済み（外していない）かどうかを付ける
fn render_search_json(db: &TryDb, http: &dyn HttpGet, query: &str) -> Result<String> {
    let mut items = Vec::new();
    for h in super::github::search_repos(http, query, 20)? {
        let registered = db.find_item_by_repo(&h.repo)?.is_some_and(|(_, removed)| !removed);
        items.push(serde_json::json!({
            "repo": h.repo, "url": h.url, "stars": h.stars, "language": h.language.as_deref().map(sanitize_for_terminal),
            "description": h.description.as_deref().map(sanitize_for_terminal), "updated_at": h.updated_at, "registered": registered,
        }));
    }
    Ok(serde_json::to_string(&serde_json::json!({ "items": items }))? + "\n")
}

fn render_preview_json(http: &dyn HttpGet, input: &str) -> Result<String> {
    let repo = parse_github_url(input)?;
    let text = super::github::fetch_readme(http, &repo)?.map(|t| sanitize_for_terminal(&t.replace("\r\n", "\n")));
    Ok(serde_json::to_string(&serde_json::json!({ "repo": repo.full_name(), "text": text }))? + "\n")
}

/// README に書かれた、手元のサーバーのポート（`localhost:8000` など）。出てきた順で、3 つまで
fn readme_ports(text: &str) -> Vec<u16> {
    let mut out: Vec<(usize, u16)> = Vec::new();
    for host in ["localhost:", "127.0.0.1:", "0.0.0.0:"] {
        for (i, _) in text.match_indices(host) {
            let digits: String = text[i + host.len()..].chars().take_while(char::is_ascii_digit).collect();
            if let Ok(p) = digits.parse::<u16>() {
                if p > 0 {
                    out.push((i, p));
                }
            }
        }
    }
    out.sort();
    let mut ports = Vec::new();
    for (_, p) in out {
        if ports.len() < 3 && !ports.contains(&p) {
            ports.push(p);
        }
    }
    ports
}

/// 「サーバーとして試す」の入力の候補。前に応答があった入力と、README に書かれたポート
fn serve_hints_json(db: &TryDb, item_id: i64, files: &[super::github::FetchedFile]) -> Result<serde_json::Value> {
    let previous = db
        .last_served_input(item_id)?
        .map(|(port, extra)| serde_json::json!({ "port": port, "args": extra.join(" ") }));
    let readme = files.iter().find(|f| f.path.eq_ignore_ascii_case("readme.md"));
    Ok(serde_json::json!({ "previous": previous, "ports": readme.map_or_else(Vec::new, |f| readme_ports(&f.content)) }))
}

/// 品目の実行の記録（新しい順）。窓の「実行の記録」の節に出す
/// 詳細に中身の先頭を入れる、結果ファイルの数
const PREVIEW_FILES: usize = 5;

fn runs_json(db: &TryDb, item_id: i64) -> Result<Vec<serde_json::Value>> {
    let mut ids = db.list_runs(item_id)?;
    ids.reverse();
    let mut out = Vec::new();
    let mut previewed = false;
    for id in ids {
        let Some(r) = db.get_run(id)? else { continue };
        let cmds: Vec<serde_json::Value> = db
            .list_run_commands(id)?
            .iter()
            .map(|c| {
                serde_json::json!({
                    "seq": c.seq, "display": sanitize_for_terminal(&crate::trial::run::shell_display(&c.argv)),
                    "exit_code": c.exit_code, "timed_out": c.timed_out, "duration_ms": c.duration_ms,
                    "stdout_tail": shown(&c.stdout_tail), "stderr_tail": shown(&c.stderr_tail),
                })
            })
            .collect();
        let sample = db.sample_record(id)?.and_then(|j| serde_json::from_str::<super::sample::SampleRecord>(&j).ok()).map(|x| {
            let dir = std::path::PathBuf::from(&x.dir);
            // 古い実行の中身は読み直さない（実行が増えても、詳細が遅くならないように）
            let previews = if std::mem::replace(&mut previewed, true) { 0 } else { PREVIEW_FILES };
            serde_json::json!({
                "copy_error": x.copy_error.as_deref().map(shown),
                "input_kind": x.input_kind, "dir": x.dir,
                "files": x.files.iter().enumerate().map(|(i, f)| serde_json::json!({"name": shown(&f.name), "bytes": f.bytes, "preview": (i < previews).then(|| super::sample::text_preview(&dir, &f.name, 1500)).flatten().map(|t| shown(&t))})).collect::<Vec<_>>(),
                "skipped": x.skipped.iter().map(|n| shown(n)).collect::<Vec<_>>(),
            })
        });
        out.push(serde_json::json!({
            "sample": sample,
            "egress": egress_json(db, r.id)?,
            "id": r.id, "status": r.status, "mode": r.mode, "image": r.image, "container": r.container,
            "started_at": r.started_at, "finished_at": r.finished_at, "cleanup": r.cleanup,
            "error": r.error.as_deref().map(shown), "published_port": r.published_port, "ready_ms": r.ready_ms,
            "stop_reason": r.stop_reason, "server_log_tail": r.server_log_tail.as_deref().map(shown),
            "commands": cmds,
        }));
    }
    Ok(out)
}

pub fn render_item_json(db: &TryDb, item_id: i64) -> Result<String> {
    let item = db.get_item(item_id)?.ok_or_else(|| anyhow!("{}", crate::tf!("品目 {} がありません", "There is no item {}", item_id)))?;
    let latest = db.latest_fetch(item.id)?;
    let ev_row = db.main_evaluation(item.id)?; // 直近（失敗かもしれない）
    let ok_row = db.main_ok_evaluation(item.id)?; // 最後に成功したもの（あとの再評価が失敗しても、これは残る）
    let (fetch_used, refetched) = fetch_used_for_report(db, &latest, &ok_row)?;
    let files = match &fetch_used {
        Some(f) => db.fetch_files(f.id)?,
        None => vec![],
    };
    let fetch_json = fetch_used.as_ref().map(|f| {
        serde_json::json!({
            "fetched_at": f.fetched_at, "ref_sha": f.ref_sha, "default_branch": f.default_branch,
            "description": f.description, "license": f.license, "bytes": f.bytes, "truncated": f.truncated,
            "files": super::github::for_evaluation(&files).iter().map(|x| serde_json::json!({"path": x.path, "bytes": x.bytes})).collect::<Vec<_>>(),
            "skipped": f.meta.skipped.iter().map(|x| serde_json::json!({"path": x.path, "reason": x.reason})).collect::<Vec<_>>(),
            "tree_truncated": f.meta.tree_truncated,
        })
    });
    let mut evaluation = serde_json::Value::Null;
    let mut problem: Option<String> = None;
    if let Some(row) = &ok_row {
        match parse_evaluation(row.result_json.as_deref().unwrap_or("")) {
            Err(e) => problem = Some(crate::tf!("保存された評価を読めません: {}", "Could not read the saved evaluation: {}", e)),
            Ok(ev) => {
                let plan = plan_evaluation(&ev, &files);
                let sample = match super::sample::sample_plan(&ev, row.schema_version, &files, &plan) {
                    Ok(p) => serde_json::json!({"ok": true, "install_index": p.install_index, "input_kind": p.kind.as_str(), "command": sanitize_for_terminal(&crate::trial::run::shell_display(&p.argv)), "reason": null}),
                    Err(why) => serde_json::json!({"ok": false, "install_index": null, "input_kind": null, "command": null, "reason": why}),
                };
                evaluation = serde_json::json!({
                    "sample": sample,
                    "version": row.version, "created_at": row.created_at, "model": row.model,
                    "depth": row.depth,
                    "unread_config_files": if row.depth < 2 {
                        let listing = db.fetch_by_id(row.fetch_id)?.map(|f| f.meta.listing).unwrap_or_default();
                        super::github::unread_required_reads(&listing, &files).iter().map(|p| sanitize_for_terminal(p)).collect::<Vec<_>>()
                    } else { vec![] },
                    "components": ev.components.iter().map(|c| serde_json::json!({"kind": sanitize_for_terminal(&c.kind), "name": sanitize_for_terminal(&c.name), "source": sanitize_for_terminal(&c.source)})).collect::<Vec<_>>(),
                    "cost_usd": row.cost_usd, "duration_ms": row.duration_ms,
                    "kind": kind_label(ev.kind), "summary": ev.summary,
                    "features": short_items(&ev.features, 5), "start_needs": short_items(&ev.start_needs, 3), "platforms": short_items(&ev.platforms, 6),
                    "injection": {
                        "level": ev.injection.level.as_str(),
                        "findings": ev.injection.findings.iter().map(|f| serde_json::json!({"source": f.source, "quote": f.quote, "note": f.note})).collect::<Vec<_>>(),
                    },
                    "risks": ev.risks.iter().map(|r| serde_json::json!({"kind": r.kind, "note": r.note, "source": r.source, "quote": r.quote})).collect::<Vec<_>>(),
                    "requires": {
                        "runtimes": ev.requires.runtimes, "services": ev.requires.services,
                        "env_vars": ev.requires.env_vars, "notes": ev.requires.notes,
                    },
                    "unknowns": ev.unknowns,
                    "plan": plan.iter().map(|e| serde_json::json!({
                        "index": e.index, "method": e.method, "command": e.command, "source": e.source,
                        "status": match e.status {
                            Status::Runnable => "runnable", Status::Caution => "caution",
                            Status::Unsupported => "unsupported", Status::Denied => "denied",
                        },
                        "label": e.status.label(), "reasons": e.reasons, "notes": e.notes, "ecosystem": e.ecosystem,
                        "sandbox_image": e.ecosystem.and_then(super::isolation::image_for),
                    })).collect::<Vec<_>>(),
                });
            }
        }
    }
    // 直近の評価が失敗したときは、その理由（窓に、赤い帯で出す）
    let last_error = ev_row.as_ref().filter(|r| !r.ok).map(|r| r.error.clone().unwrap_or_default());
    let history: Vec<serde_json::Value> = db
        .list_evaluations(item.id)?
        .iter()
        .map(|r| serde_json::json!({
            "version": r.version, "created_at": r.created_at, "ok": r.ok, "depth": r.depth,
            "injection_level": r.injection_level, "cost_usd": r.cost_usd, "error": r.error,
        }))
        .collect();
    let runs = runs_json(db, item.id)?;
    let serve_hints = serve_hints_json(db, item.id, &files)?;
    Ok(serde_json::to_string_pretty(&serde_json::json!({
        "item": {"item_id": item.id, "session_id": item.session_id, "repo": item.repo, "url": item.url, "status": item.status, "created_at": item.created_at},
        "fetch": fetch_json, "refetched_after_evaluation": refetched,
        "evaluation": evaluation, "problem": problem, "last_error": last_error, "history": history,
        "runs": runs,
        "egress_tools": egress_tools_json(),
        "serve_hints": serve_hints,
        "readmes": readmes_json(&files),
        "translations": translations_json(db, item.id)?,
        "similar_query": super::github::similar_query(
            latest.as_ref().map_or(&[][..], |f| &f.meta.topics),
            latest.as_ref().and_then(|f| f.description.as_deref()),
            item.repo.rsplit('/').next().unwrap_or(&item.repo),
        ),
    }))? + "\n")
}

/// 実行計画の検査結果を、窓が読む JSON で出す（実行はしない。md 版と同じ検査を通す）
pub fn render_plan_json(db: &TryDb, session_id: i64) -> Result<String> {
    let mut items_json = Vec::new();
    for it in db.list_items(session_id)? {
        let latest = db.latest_fetch(it.id)?;
        let row = db.main_ok_evaluation(it.id)?;
        let mut entry = serde_json::json!({
            "item_id": it.id, "repo": it.repo, "url": it.url,
            "status": it.status, "evaluated": false, "problem": null, "entries": [],
        });
        if let Some(row) = row {
            let (fetch, _) = fetch_used_for_report(db, &latest, &Some(row.clone()))?;
            let files = match &fetch {
                Some(f) => db.fetch_files(f.id)?,
                None => vec![],
            };
            match parse_evaluation(row.result_json.as_deref().unwrap_or("")) {
                Err(e) => entry["problem"] = serde_json::json!(crate::tf!("保存された評価を読めません: {}", "Could not read the saved evaluation: {}", e)),
                Ok(ev) => {
                    let plan = plan_evaluation(&ev, &files);
                    entry["evaluated"] = serde_json::json!(true);
                    entry["version"] = serde_json::json!(row.version);
                    entry["summary"] = serde_json::json!(ev.summary);
                    entry["kind"] = serde_json::json!(kind_label(ev.kind));
                    entry["injection_level"] = serde_json::json!(ev.injection.level.as_str());
                    entry["entries"] = serde_json::json!(plan
                        .iter()
                        .map(|e| serde_json::json!({
                            "index": e.index, "method": e.method, "command": e.command, "source": e.source,
                            "status": match e.status {
                                Status::Runnable => "runnable",
                                Status::Caution => "caution",
                                Status::Unsupported => "unsupported",
                                Status::Denied => "denied",
                            },
                            "label": e.status.label(), "reasons": e.reasons, "notes": e.notes, "ecosystem": e.ecosystem,
                        "sandbox_image": e.ecosystem.and_then(super::isolation::image_for),
                        }))
                        .collect::<Vec<_>>());
                }
            }
        }
        items_json.push(entry);
    }
    Ok(serde_json::to_string_pretty(&serde_json::json!({"session_id": session_id, "items": items_json}))? + "\n")
}

fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Library => crate::tr!("ライブラリ", "library"),
        Kind::Cli => "CLI",
        Kind::Plugin => crate::tr!("プラグイン", "plugin"),
        Kind::App => crate::tr!("アプリ", "app"),
        Kind::Other => crate::tr!("その他", "other"),
    }
}

/// レポートに見せる取得。評価があれば、評価に使った取得（取り直したあとでも、入力の記録がずれないように）。
/// 2 つ目の値は、評価のあとに取り直しているか。
fn fetch_used_for_report(
    db: &TryDb,
    latest: &Option<FetchRow>,
    eval: &Option<EvaluationRow>,
) -> Result<(Option<FetchRow>, bool)> {
    if let Some(e) = eval {
        if let Some(used) = db.fetch_by_id(e.fetch_id)? {
            let refetched = latest.as_ref().map_or(false, |l| l.id != used.id);
            return Ok((Some(used), refetched));
        }
    }
    Ok((latest.clone(), false))
}

pub fn render_report_md(db: &TryDb, session_id: i64) -> Result<String> {
    let mut s = String::new();
    writeln!(s, "{}", crate::tf!("# 試用レポート（セッション {}）\n", "# Trial report (session {})\n", session_id))?;
    let items = db.list_items(session_id)?;
    if items.is_empty() {
        writeln!(s, "{}", crate::tr!("（品目がありません）", "(no items)"))?;
        return Ok(s);
    }
    writeln!(s, "{}", crate::tr!("| 品目 | リポジトリ | 状態 | 注意 |", "| Item | Repository | Status | Notes |"))?;
    writeln!(s, "|---|---|---|---|")?;
    let mut details = String::new();
    for it in &items {
        let latest = db.latest_fetch(it.id)?;
        let eval = db.main_evaluation(it.id)?;
        // 中身を出す評価（直近が失敗なら、直前の成功）。取得の記録と注意は、この評価が使ったものにそろえる
        let shown = match &eval {
            Some(e) if !e.ok => db.main_ok_evaluation(it.id)?.or_else(|| eval.clone()),
            _ => eval.clone(),
        };
        let (fetch, refetched) = fetch_used_for_report(db, &latest, &shown)?;
        let mut notes: Vec<String> = Vec::new();
        if let Some(f) = &fetch {
            if f.truncated {
                notes.push(crate::tr!("上限で一部を読んでいない", "some not read because of limits").into());
            }
        }
        if let Some(e) = &shown {
            if let Some(l) = e.injection_level.as_deref() {
                if l != "none" {
                    notes.push(crate::tf!("injection の疑い: {}", "injection suspected: {}", l));
                }
            }
        }
        writeln!(s, "| {} | {} | {} | {} |", it.id, it.repo, status_label(&it.status), notes.join(" / "))?;

        writeln!(details, "\n## [{}] {}\n", it.id, it.repo)?;
        writeln!(details, "- URL: {}", it.url)?;
        let Some(f) = fetch else {
            writeln!(details, "{}", crate::tr!("- 取得: まだ（`mrtrial fetch`）", "- Fetch: not yet (`mrtrial fetch`)"))?;
            continue;
        };
        writeln!(details, "{}", crate::tf!("- 読んだ版: commit `{}`（{}）", "- Version read: commit `{}` ({})", f.ref_sha, f.default_branch))?;
        if let Some(d) = &f.description {
            writeln!(details, "{}", crate::tf!("- GitHub の説明: {}", "- Description on GitHub: {}", md_text(d)))?;
        }
        writeln!(details, "{}", crate::tf!("- ライセンス（GitHub）: {}", "- License (GitHub): {}", md_text(f.license.as_deref().unwrap_or(crate::tr!("不明", "unknown")))))?;
        if refetched {
            writeln!(details, "{}", crate::tr!("- ※ この評価のあとに、取得し直しています。**下の入力は、評価に使った取得のものです**（最新の取得とは違います）", "- * Fetched again after this evaluation. **The input below is what the evaluation used** (not the latest fetch)"))?;
        }
        let files = db.fetch_files(f.id)?;
        writeln!(
            details,
            "{}", crate::tf!("- **どの入力で確かめたか**: {} 件・{} バイト（{}）{}", "- **Checked against**: {} files, {} bytes ({}){}",
            files.len(),
            f.bytes,
            files.iter().map(|x| md_text(&x.path)).collect::<Vec<_>>().join(", "),
            if f.truncated { crate::tr!("。**上限により、一部を読んでいません**", ". **Some were not read because of limits**") } else { "" }))?;
        for sk in &f.meta.skipped {
            writeln!(details, "{}", crate::tf!("  - 読まなかった: {}（{}）", "  - not read: {} ({})", md_text(&sk.path), md_text(&sk.reason)))?;
        }
        let Some(e) = eval else {
            writeln!(details, "{}", crate::tr!("- 評価: まだ", "- Evaluation: not yet"))?;
            continue;
        };
        writeln!(details, "{}", crate::tf!("- 評価: {}", "- Evaluation: {}", md_text(&describe_eval(&e))))?;
        // 直近が失敗でも、前の成功した評価の内容は残す（失敗に隠さない）
        let e = if e.ok {
            e
        } else {
            match db.main_ok_evaluation(it.id)? {
                Some(good) => {
                    writeln!(details, "{}", crate::tf!("- 直前の成功した評価の内容を、下に残します（版 {}）", "- The previous successful evaluation is kept below (version {})", good.version))?;
                    good
                }
                None => continue,
            }
        };
        let Some(json) = e.result_json.as_deref().filter(|_| e.ok) else {
            continue;
        };
        match parse_evaluation(json) {
            Err(err) => writeln!(details, "{}", crate::tf!("  - 保存された評価を読めません: {}", "  - Could not read the saved evaluation: {}", md_text(&err.to_string())))?,
            Ok(ev) => {
                writeln!(details, "{}", crate::tf!("- 種類: {}", "- Kind: {}", kind_label(ev.kind)))?;
                writeln!(details, "\n{}\n", md_text(&ev.summary))?;
                for (title, items) in [(crate::tr!("何ができるか", "What you can do"), &ev.features), (crate::tr!("始めるのに要るもの", "To get started"), &ev.start_needs), (crate::tr!("動く場所", "Runs on"), &ev.platforms)] {
                    if !items.is_empty() {
                        writeln!(details, "**{}**: {}\n", title, short_items(items, 6).iter().map(|x| md_text(x)).collect::<Vec<_>>().join(crate::tr!(" ／ ", " / ")))?;
                    }
                }
                if !ev.components.is_empty() {
                    writeln!(details, "{}", crate::tf!("**含まれるコンポーネント（読んだファイルから・{} 件）**:", "**Components (from the files read, {})**:", ev.components.len()))?;
                    for c in &ev.components {
                        writeln!(details, "- {} `{}`（{}）", md_text(&c.kind), md_text(&c.name), md_text(&c.source))?;
                    }
                    writeln!(details)?;
                }
                let eval_files = db.fetch_files(e.fetch_id)?;
                if e.depth < 2 {
                    let unread = super::github::unread_required_reads(&db.fetch_by_id(e.fetch_id)?.map(|f| f.meta.listing).unwrap_or_default(), &eval_files);
                    if !unread.is_empty() {
                        let shown: Vec<String> = unread.iter().take(5).map(|p| format!("`{}`", md_text(p))).collect();
                        writeln!(details, "{}", crate::tf!("※ 一読は README が中心で、次の設定・説明のファイルを読んでいません（{} 件: {}{}）。読むには `mrtrial fetch --depth 2` のあと `mrtrial eval --depth 2`", "* Glance is README-centred and did not read these settings and description files ({}: {}{}). To read them, run `mrtrial fetch --depth 2` then `mrtrial eval --depth 2`",
                            unread.len(), shown.join(crate::tr!("、", ", ")), if unread.len() > 5 { crate::tr!(" ほか", " and more") } else { "" }))?;
                        writeln!(details)?;
                    }
                }
                let checks = verify_quotes(&ev, &eval_files);
                let bad: Vec<_> = checks.iter().filter(|c| !c.ok).collect();
                if !bad.is_empty() {
                    writeln!(details, "{}", crate::tf!("**根拠（引用）を確認できなかった項目: {} 件**", "**Items whose quoted evidence could not be verified: {}**", bad.len()))?;
                    for c in bad {
                        writeln!(details, "{}", crate::tf!("- {}（{}）: {}", "- {} ({}): {}", c.label, md_text(&c.source), c.reason.as_deref().unwrap_or("")))?;
                    }
                    writeln!(details)?;
                }
                if !ev.install.is_empty() {
                    writeln!(details, "{}", crate::tr!("入れ方の候補（実行はしていません）:", "Install candidates (not run):"))?;
                    for c in &ev.install {
                        writeln!(details, "{}", crate::tf!("- （{}・{}）", "- ({}, {})", md_text(&c.method), md_text(&c.source)))?;
                        writeln!(details, "{}", md_code(&c.command, "  "))?;
                    }
                }
                if !ev.risks.is_empty() {
                    writeln!(details, "{}", crate::tr!("\n注意:", "\nCautions:"))?;
                    for r in &ev.risks {
                        writeln!(details, "{}", crate::tf!("- [{}] {}（{}）", "- [{}] {} ({})", md_text(&r.kind), md_text(&r.note), md_text(&r.source)))?;
                    }
                }
                if !ev.unknowns.is_empty() {
                    writeln!(details, "{}", crate::tr!("\n読んだだけでは分からないこと:", "\nWhat reading alone can't tell:"))?;
                    for u in &ev.unknowns {
                        writeln!(details, "- {}", md_text(u))?;
                    }
                }
            }
        }
    }
    s.push_str(&details);
    Ok(s)
}

pub fn render_report_json(db: &TryDb, session_id: i64) -> Result<String> {
    let mut arr = Vec::new();
    for it in db.list_items(session_id)? {
        let latest = db.latest_fetch(it.id)?;
        let eval = db.main_evaluation(it.id)?;
        let (fetch, _) = fetch_used_for_report(db, &latest, &eval)?;
        let files = match &fetch {
            Some(f) => db.fetch_files(f.id)?.into_iter().map(|x| serde_json::json!({"path": x.path, "bytes": x.bytes})).collect(),
            None => Vec::new(),
        };
        arr.push(serde_json::json!({
            "item_id": it.id,
            "repo": it.repo,
            "url": it.url,
            "status": it.status,
            "fetch": fetch.as_ref().map(|f| serde_json::json!({
                "ref_sha": f.ref_sha,
                "default_branch": f.default_branch,
                "license": f.license,
                "bytes": f.bytes,
                "truncated": f.truncated,
                "files": files,
                "skipped": f.meta.skipped,
            })),
            "evaluation": eval.as_ref().map(|e| serde_json::json!({
                "version": e.version,
                "model": e.model,
                "ok": e.ok,
                "injection_level": e.injection_level,
                "error": e.error,
                "result": e.result_json.as_deref().and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()),
            })),
        }));
    }
    Ok(serde_json::to_string_pretty(&serde_json::json!({"session_id": session_id, "items": arr}))? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::db::NewEvaluation;
    use crate::trial::github::tests::fake_repo;

    fn setup() -> (TryDb, i64, i64) {
        let db = TryDb::open_in_memory().unwrap();
        let (http, _) = fake_repo();
        cmd_add(&db, &["https://github.com/o/r".to_string(), "https://example.com/x".to_string()], "n", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        cmd_fetch(&db, &http, Some(sid), false, None, None).unwrap();
        let item = db.list_items(sid).unwrap()[0].id;
        (db, sid, item)
    }

    /// 精査用の取得（`skills/a/SKILL.md` を含む）に答える偽の HTTP
    fn http_with_a_skill() -> super::super::github::tests::FakeHttp {
        let (mut http, _) = fake_repo();
        let base = "https://api.github.com/repos/o/r";
        let sha = super::super::github::tests::SHA;
        let tree = r#"{"truncated":false,"tree":[
            {"path":"README.md","type":"blob","size":20},
            {"path":".mcp.json","type":"blob","size":30},
            {"path":"skills/a/SKILL.md","type":"blob","size":16}
        ]}"#;
        http.routes.insert(format!("{}/git/trees/{}?recursive=1", base, sha), (200, tree.as_bytes().to_vec()));
        http.routes.insert(format!("{}/contents/skills/a/SKILL.md?ref={}", base, sha), (200, b"---\nname: a\n---".to_vec()));
        http.routes.insert(format!("{}/contents/.mcp.json?ref={}", base, sha), (200, b"{\"mcpServers\":{}}".to_vec()));
        http
    }

    /// `fetch --depth 2`: 精査の取得を、一読の取得とは別に残す。評価済みの品目の状態を下げない。済みのものは取り直さない（--again で取り直す）
    #[test]
    fn fetch_depth_2_is_kept_apart_and_does_not_downgrade_the_item() {
        let (db, sid, item) = setup();
        db.set_item_status(item, "evaluated").unwrap();
        let d1 = db.latest_fetch_at_depth(item, 1).unwrap().unwrap().id;
        let http = http_with_a_skill();
        cmd_fetch_at(&db, &http, Some(sid), false, false, None, None, 2).unwrap();
        let d2 = db.latest_fetch_at_depth(item, 2).unwrap().unwrap();
        let paths: Vec<String> = db.fetch_files(d2.id).unwrap().into_iter().map(|f| f.path).collect();
        assert!(paths.contains(&"skills/a/SKILL.md".to_string()) && paths.contains(&".mcp.json".to_string()), "{paths:?}");
        assert_eq!(db.latest_fetch_at_depth(item, 1).unwrap().unwrap().id, d1, "一読の取得は、そのまま");
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "evaluated", "評価済みを、取得済みに戻さない");
        // 済みのものは、取りに行かない
        let n = http.calls.lock().unwrap().len();
        cmd_fetch_at(&db, &http, Some(sid), false, false, None, None, 2).unwrap();
        assert_eq!(http.calls.lock().unwrap().len(), n);
        cmd_fetch_at(&db, &http, Some(sid), true, false, None, None, 2).unwrap();
        assert!(http.calls.lock().unwrap().len() > n, "--again は取り直す");
    }

    /// `--if-changed`: 同じ commit なら 2 回の問い合わせで終え、保存済みを使う。進んだとき・前回読めなかったファイルがあるときは取り直し、確かめられなければ失敗
    #[test]
    fn fetch_if_changed_reuses_the_saved_files_only_when_they_are_still_current() {
        let (db, sid, item) = setup();
        let run = |http: &super::super::github::tests::FakeHttp| {
            let n = http.calls.lock().unwrap().len();
            let r = cmd_fetch_at(&db, http, Some(sid), false, true, Some(item), None, 2);
            (r.is_ok(), http.calls.lock().unwrap().len() - n, db.latest_fetch_at_depth(item, 2).unwrap().map(|f| f.id))
        };
        let http = http_with_a_skill();
        let (_, _, first) = run(&http);
        assert!(first.is_some(), "精査の取得が無ければ、取る");
        assert_eq!(run(&http), (true, 2, first), "同じ commit なら、取り直さない");

        let sha = super::super::github::tests::SHA;
        let newer = "b".repeat(40);
        let mut moved = http_with_a_skill();
        for (url, v) in http_with_a_skill().routes {
            moved.routes.insert(url.replace(sha, &newer), v);
        }
        moved.routes.insert("https://api.github.com/repos/o/r/commits/main".into(), (200, newer.clone().into_bytes()));
        let (ok, _, second) = run(&moved);
        assert!(ok && second != first, "進んでいれば、取り直す");

        let mut limited = http_with_a_skill();
        limited.routes.insert(format!("https://api.github.com/repos/o/r/contents/.mcp.json?ref={}", sha), (403, vec![]));
        let (ok, _, partial) = run(&limited);
        assert!(ok && db.fetch_by_id(partial.unwrap()).unwrap().unwrap().meta.incomplete);
        let (ok, calls, full) = run(&http);
        assert!(ok && calls > 2 && full != partial, "読めなかったファイルがあれば、同じ commit でも取り直す");

        let mut down = http_with_a_skill();
        down.routes.insert("https://api.github.com/repos/o/r/commits/main".into(), (403, vec![]));
        assert_eq!(run(&down), (false, 2, full), "確かめられなければ、失敗にする");
    }

    /// 一読で誤誘導の疑いがあり、そのあとの精査が失敗しても、`report` に疑いの注意が残る
    #[test]
    fn the_report_keeps_the_injection_warning_when_the_newest_evaluation_failed() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        seed_depth_eval(&db, item, fid, 1, "一読の概要", true);
        let good = db.latest_evaluation(item).unwrap().unwrap();
        db.add_evaluation(&NewEvaluation { depth: 1, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 3,
            result_json: good.result_json.as_deref(), injection_level: Some("high"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
        seed_depth_eval(&db, item, fid, 2, "", false);
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("injection の疑い: high") || md.contains("injection suspected: high"), "{md}");
    }

    /// 精査の取得を先にした品目も、一読の取得は、飛ばされず取れる（状態が「取得済み」でも、一読の取得が無ければ取る）
    #[test]
    fn a_depth_2_fetch_first_does_not_stop_the_depth_1_fetch() {
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        let item = db.list_items(sid).unwrap()[0].id;
        cmd_fetch_at(&db, &http_with_a_skill(), Some(sid), false, false, None, None, 2).unwrap();
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "fetched");
        assert!(db.latest_fetch_at_depth(item, 1).unwrap().is_none());
        let (http, _) = fake_repo();
        cmd_fetch(&db, &http, Some(sid), false, None, None).unwrap();
        assert!(db.latest_fetch_at_depth(item, 1).unwrap().is_some(), "一読の取得も取れた");
        assert!(db.latest_fetch_at_depth(item, 2).unwrap().is_some());
    }

    /// `eval --depth 2`: 精査の取得が無ければ、何も送らずに断り、次の手を示す。あれば、精査の取得から評価し、結果（失敗も）を、深さ 2・版 4 で残す
    #[tokio::test]
    async fn eval_depth_2_needs_a_depth_2_fetch_and_records_depth_2() {
        let (db, sid, item) = setup();
        let never = |_: &str| -> Result<bool> { panic!("取得が無いときは、確認も求めない") };
        let e = cmd_eval(&db, &EvalOpts { depth: 2, ..opts(Some(sid), false, false, "/no/such/claude") }, &never).await.unwrap_err().to_string();
        assert!(e.contains("fetch --depth 2") || e.contains("精査用の取得"), "{e}");
        let e = cmd_eval(&db, &EvalOpts { item: Some(item), depth: 2, ..opts(Some(sid), false, false, "/no/such/claude") }, &never).await.unwrap_err().to_string();
        assert!(e.contains("fetch --depth 2"), "{e}");
        assert!(db.latest_evaluation(item).unwrap().is_none(), "何も記録しない");

        cmd_fetch_at(&db, &http_with_a_skill(), Some(sid), false, false, None, None, 2).unwrap();
        let (targets, _) = plan_eval(&db, sid, 2).unwrap();
        assert!(targets[0].prompt.contains("skills/a/SKILL.md") && targets[0].prompt.contains("`components`"));
        // 実行ファイルが無くても、失敗が、深さ 2・版 4 で残る
        let e = cmd_eval(&db, &EvalOpts { depth: 2, ..opts(Some(sid), false, true, "/no/such/claude") }, &never).await.unwrap_err().to_string();
        assert!(e.contains("評価に失敗"), "{e}");
        let row = db.latest_evaluation(item).unwrap().unwrap();
        assert_eq!((row.ok, row.depth, row.schema_version), (false, 2, 4));
        // 一読は、今までの取得で、今までどおり
        let (t1, _) = plan_eval(&db, sid, 1).unwrap();
        assert!(!t1[0].prompt.contains("skills/a/SKILL.md"));
    }

    /// 一読の結果には、一覧にあるのに読んでいない設定・説明のファイルがあるときだけ、その名前と件数を出す（`report`・窓用の JSON）。精査の結果・無いときは、出さない
    #[test]
    fn depth_1_results_name_the_unread_config_files_only_when_there_are_some() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        let ev = serde_json::json!({
            "summary": "s", "kind": "plugin", "features": [], "start_needs": [], "platforms": [],
            "install": [], "requires": {}, "risks": [], "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        let add = |depth: i64, fetch: i64| db.add_evaluation(&NewEvaluation { depth, item_id: item, fetch_id: fetch, model: "m", prompt_hash: "h", schema_version: 3,
            result_json: Some(&ev), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
        // 一覧に、読んでいない足すものが無い取得: 何も出さない
        add(1, fid);
        assert!(!render_report_md(&db, sid).unwrap().contains("一読は README が中心"));
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(v["evaluation"]["unread_config_files"].as_array().unwrap().len(), 0);
        // 一覧に、読んでいない足すものがある取得で一読: 名前と件数が出る
        let mut r = super::super::github::FetchResult { incomplete: false,
            owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
            description: None, license: None, topics: vec![], tree_truncated: false, truncated: false,
            files: vec![super::super::github::FetchedFile { path: "README.md".into(), bytes: 4, content: "demo".into() }],
            skipped: vec![], listing: vec!["README.md".into(), ".mcp.json".into(), "skills/a/SKILL.md".into(), "src/x.py".into()], listing_total: 4,
        };
        let f2 = db.save_fetch(item, &r).unwrap();
        add(1, f2);
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("一読は README が中心") && md.contains("2 件") && md.contains("skills/a/SKILL.md") && !md.contains("src/x.py"), "{md}");
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(v["evaluation"]["unread_config_files"], serde_json::json!([".mcp.json", "skills/a/SKILL.md"]));
        // 精査の結果: 出さない（読んだので）
        r.files.push(super::super::github::FetchedFile { path: ".mcp.json".into(), bytes: 2, content: "{}".into() });
        let f3 = db.save_fetch_with(item, &r, true).unwrap();
        add(2, f3);
        assert!(!render_report_md(&db, sid).unwrap().contains("一読は README が中心"));
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!((v["evaluation"]["depth"].clone(), v["evaluation"]["unread_config_files"].as_array().unwrap().len()), (serde_json::json!(2), 0));
    }

    /// 評価の深さごとに、概要の違う成功した評価を保存する（どの評価が、画面・計画に使われたかを、概要で見分ける）
    fn seed_depth_eval(db: &TryDb, item: i64, fid: i64, depth: i64, summary: &str, ok: bool) {
        let json = serde_json::json!({
            "summary": summary, "kind": "library", "features": [], "start_needs": [], "platforms": [],
            "install": [{"method": "pip", "command": "pip install demo", "source": "README.md", "quote": "demo"}],
            "requires": {}, "risks": [], "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: if depth >= 2 { 4 } else { 3 },
            result_json: if ok { Some(&json) } else { None }, injection_level: Some("none"), duration_ms: None, cost_usd: None, ok,
            error: if ok { None } else { Some("精査の失敗") } }).unwrap();
    }

    /// 一読が成功し、精査が失敗した品目: 失敗は直近として見え、成功した一読は、画面・`report`・計画・一覧から隠れない。
    /// そのあとに一読を取り直して成功したら、古い精査の失敗は、新しい成功を隠さない
    #[test]
    fn a_failed_depth_2_keeps_the_good_depth_1_visible_and_never_hides_a_newer_success() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        seed_depth_eval(&db, item, fid, 1, "一読の概要", true); // 版 1
        seed_depth_eval(&db, item, fid, 2, "", false); // 版 2: 精査が失敗
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(d["last_error"], "精査の失敗", "失敗の理由は、直近として出る");
        assert_eq!((d["evaluation"]["version"].as_i64(), d["evaluation"]["depth"].as_i64(), d["evaluation"]["summary"].as_str()), (Some(1), Some(1), Some("一読の概要")), "成功した一読は、残る");
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("失敗") && md.contains("一読の概要") && md.contains("直前の成功した評価の内容"), "report は、失敗を示したうえで、成功した一読の中身を残す: {md}");
        let l: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        assert_eq!((l["items"][0]["evaluated"].as_bool(), l["items"][0]["version"].as_i64()), (Some(true), Some(1)));
        assert_eq!(plan_for_item(&db, item).unwrap().row.version, 1);
        // 一読を取り直して成功: 古い精査の失敗は、新しい成功を隠さない
        seed_depth_eval(&db, item, fid, 1, "取り直した一読の概要", true); // 版 3
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert!(d["last_error"].is_null(), "古い失敗を、今の失敗として出さない: {d}");
        assert_eq!((d["evaluation"]["version"].as_i64(), d["evaluation"]["summary"].as_str()), (Some(3), Some("取り直した一読の概要")));
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("取り直した一読の概要") && !md.contains("直前の成功した評価の内容"), "{md}");
        assert_eq!(plan_for_item(&db, item).unwrap().row.version, 3);
    }

    /// 一読のあとに取り直し、精査が失敗した品目の `report`: 下に残す一読と、同じ取得の記録を出す
    #[test]
    fn the_report_shows_the_fetch_of_the_evaluation_it_keeps_when_the_newest_one_failed() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        seed_depth_eval(&db, item, fid, 1, "一読の概要", true);
        let mut newer = db.fetch_by_id(fid).unwrap().unwrap();
        newer.ref_sha = "f".repeat(40);
        let fr = super::super::github::FetchResult { incomplete: false, topics: vec![], owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: newer.ref_sha.clone(),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1, listing: vec!["README.md".into()],
            files: vec![super::super::github::FetchedFile { path: "NEWER.md".into(), bytes: 1, content: "x".into() }], skipped: vec![] };
        let new_fid = db.save_fetch_with(item, &fr, true).unwrap();
        seed_depth_eval(&db, item, new_fid, 2, "", false);
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("一読の概要") && !md.contains("NEWER.md") && !md.contains(&"f".repeat(12)), "{md}");
    }

    /// 計画・計画の JSON・一覧の JSON・品目の JSON・`report` は、精査の成功を、あとの一読の成功より優先して読む
    /// （最新の評価の取得に戻ると、精査を実行した品目の計画に、一読の内容が出続ける）
    #[test]
    fn plan_list_item_and_report_prefer_a_successful_depth_2_over_a_newer_depth_1() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        seed_depth_eval(&db, item, fid, 1, "概要 1", true); // 版 1
        seed_depth_eval(&db, item, fid, 2, "概要 2", true); // 版 2
        seed_depth_eval(&db, item, fid, 1, "概要 3", true); // 版 3（あとの一読）
        assert_eq!(db.latest_evaluation(item).unwrap().unwrap().version, 3, "最新は、一読（版 3）");
        let plan = plan_for_item(&db, item).unwrap();
        assert_eq!((plan.row.version, plan.row.depth, plan.ev.summary.as_str()), (2, 2, "概要 2"), "plan_for_item");
        let p: serde_json::Value = serde_json::from_str(&render_plan_json(&db, sid).unwrap()).unwrap();
        assert_eq!((p["items"][0]["version"].as_i64(), p["items"][0]["summary"].as_str()), (Some(2), Some("概要 2")), "render_plan_json");
        let l: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        assert_eq!(l["items"][0]["version"].as_i64(), Some(2), "render_items_json");
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!((d["evaluation"]["version"].as_i64(), d["evaluation"]["summary"].as_str()), (Some(2), Some("概要 2")), "render_item_json");
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("概要 2") && !md.contains("概要 3"), "render_report_md: {md}");
        let rj: serde_json::Value = serde_json::from_str(&render_report_json(&db, sid).unwrap()).unwrap();
        assert!(rj.to_string().contains("概要 2") && !rj.to_string().contains("概要 3"), "render_report_json: {rj}");
        // 履歴は、全部並ぶ（版 3・2・1）
        assert_eq!(d["history"].as_array().unwrap().len(), 3);
    }

    /// 精査の取得に失敗しても、すでに取得か評価がある品目の状態を下げない（成功のときと同じ）。まだ 1 度も取得できていない品目だけ、取得失敗にする。一読の失敗は、今までどおり
    #[test]
    fn a_failed_depth_2_fetch_does_not_downgrade_an_item_that_already_has_a_fetch() {
        let (db, sid, item) = setup();
        db.set_item_status(item, "evaluated").unwrap();
        let (mut broken, _) = fake_repo();
        broken.routes.clear();
        assert!(cmd_fetch_at(&db, &broken, Some(sid), false, false, None, None, 2).is_err(), "失敗は、エラーで返す");
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "evaluated", "評価済みを、取得失敗に落とさない");
        assert!(db.latest_fetch_at_depth(item, 2).unwrap().is_none());
        // 取得済み（評価前）も、同じ
        db.set_item_status(item, "fetched").unwrap();
        assert!(cmd_fetch_at(&db, &broken, Some(sid), false, false, None, None, 2).is_err());
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "fetched");
        // まだ 1 度も取得できていない品目は、精査の取得の失敗で、取得失敗になる
        let db2 = TryDb::open_in_memory().unwrap();
        cmd_add(&db2, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let sid2 = db2.latest_session_id().unwrap().unwrap();
        assert!(cmd_fetch_at(&db2, &broken, Some(sid2), false, false, None, None, 2).is_err());
        assert_eq!(db2.list_items(sid2).unwrap()[0].status, "fetch_failed");
        // 一読の取得の失敗は、今までどおり、取得失敗にする
        let db3 = TryDb::open_in_memory().unwrap();
        cmd_add(&db3, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let sid3 = db3.latest_session_id().unwrap().unwrap();
        assert!(cmd_fetch_at(&db3, &broken, Some(sid3), false, false, None, None, 1).is_err());
        assert_eq!(db3.list_items(sid3).unwrap()[0].status, "fetch_failed");
    }

    /// `eval --depth 2` が成功したとき: 結果が、深さ 2・スキーマ版 4 で、精査の取得に結びついて保存される。足すものの引用は、確認できる。
    /// 主の評価（画面・計画）は、精査になる。一読の結果は、そのまま残る
    #[tokio::test]
    async fn eval_depth_2_success_saves_depth_2_schema_version_4_and_becomes_the_main_evaluation() {
        use std::os::unix::fs::PermissionsExt;
        let (db, sid, item) = setup();
        seed_depth_eval(&db, item, db.latest_fetch(item).unwrap().unwrap().id, 1, "一読の概要", true); // 先に、一読が成功している
        cmd_fetch_at(&db, &http_with_a_skill(), Some(sid), false, false, None, None, 2).unwrap();
        let d2_fetch = db.latest_fetch_at_depth(item, 2).unwrap().unwrap().id;
        let dir = crate::ai_runner::TempWorkdir::new("mrtrial-test-fake-eval2").unwrap();
        let structured = serde_json::json!({
            "summary": "精査の概要", "kind": "plugin", "features": [], "start_needs": [], "platforms": [],
            "install": [], "requires": {}, "risks": [], "injection": {"level": "none", "findings": []}, "unknowns": [],
            "components": [{"kind": "skill", "name": "a", "source": "skills/a/SKILL.md", "quote": "name: a"}]
        });
        let envelope = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": "", "structured_output": structured,
            "total_cost_usd": 0.02, "duration_ms": 10, "session_id": "s"});
        std::fs::write(dir.path().join("out.json"), envelope.to_string()).unwrap();
        let program = dir.path().join("claude");
        std::fs::write(&program, format!("#!/bin/sh\ncat >/dev/null\ncat '{}'\n", dir.path().join("out.json").display())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let never = |_: &str| -> Result<bool> { panic!("--yes のとき、確認を求めない") };
        cmd_eval(&db, &EvalOpts { depth: 2, ..opts(Some(sid), false, true, &program.display().to_string()) }, &never).await.unwrap();
        let row = db.latest_evaluation(item).unwrap().unwrap();
        assert_eq!((row.ok, row.depth, row.schema_version, row.fetch_id), (true, 2, 4, d2_fetch));
        let main = db.main_ok_evaluation(item).unwrap().unwrap();
        assert_eq!((main.id, main.depth), (row.id, 2), "主は、精査");
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "evaluated");
        // 画面（品目の JSON）・計画・report が、精査の結果を使う。足すものの引用は、確認できている
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!((d["evaluation"]["depth"].as_i64(), d["evaluation"]["summary"].as_str()), (Some(2), Some("精査の概要")));
        assert_eq!(d["evaluation"]["components"].as_array().unwrap().len(), 1);
        assert_eq!(plan_for_item(&db, item).unwrap().row.depth, 2);
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("精査の概要") && md.contains("含まれるコンポーネント") && !md.contains("根拠（引用）を確認できなかった"), "{md}");
        // 一読の結果は、履歴に残る
        assert_eq!(d["history"].as_array().unwrap().len(), 2);
    }

    /// 一覧の評価の行に、精査だと分かる印が出る（一読は、今までの表示のまま）
    #[test]
    fn describe_eval_marks_depth_2_only() {
        let (db, _sid, item, fid) = seeded_without_evaluation();
        let add = |depth: i64| db.add_evaluation(&NewEvaluation { depth, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 3,
            result_json: Some("{}"), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
        add(1);
        add(2);
        let rows = db.list_evaluations(item).unwrap();
        assert!(!describe_eval(&rows[1]).contains("精査") && describe_eval(&rows[0]).contains("精査"), "{} / {}", describe_eval(&rows[0]), describe_eval(&rows[1]));
    }

    #[test]
    fn add_skips_invalid_urls_and_requires_at_least_one_valid() {
        let db = TryDb::open_in_memory().unwrap();
        assert!(cmd_add(&db, &["https://example.com/x".to_string()], "", None).is_err());
        assert!(db.latest_session_id().unwrap().is_none(), "不正な URL だけなら、セッションを作らない");
        cmd_add(&db, &["https://github.com/o/r".to_string(), "bad".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        assert_eq!(db.list_items(sid).unwrap().len(), 1);
    }

    #[test]
    fn fetch_and_eval_can_target_one_item_and_summary_only_calls_nothing() {
        let (db, sid, item) = setup();
        // 2 件目（未取得）を足す
        cmd_add(&db, &["o/second".to_string()], "", Some(sid)).unwrap();
        let second = db.list_items(sid).unwrap().into_iter().find(|i| i.repo == "o/second").unwrap().id;
        let (http, _) = fake_repo();
        // 1 件だけ取得: 取得済みの [item] には、手を出さない
        // （偽の GitHub には o/r しかないので、o/second の取得は失敗する。それでも、o/r には、触れない）
        assert!(cmd_fetch(&db, &http, Some(sid), false, Some(second), None).is_err());
        assert!(http.calls.lock().unwrap().iter().all(|c| c.contains("o/second") || !c.contains("o/r")), "{:?}", http.calls.lock().unwrap());
        assert!(cmd_fetch(&db, &http, Some(sid), false, Some(9999), None).is_err(), "無い品目は、エラー");
        // 評価の予定だけ: 確認も LLM も要らない（存在しない claude でも通る）
        let never = |_: &str| -> Result<bool> { panic!("--summary-only で確認を求めない") };
        let mut o = opts(Some(sid), false, false, "/no/such/claude");
        o.summary_only = true;
        o.item = Some(item);
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(cmd_eval(&db, &o, &never)).unwrap();
        // 品目が無い／未取得だけを指定: エラー（何も送らない）
        o.item = Some(9999);
        assert!(tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(cmd_eval(&db, &o, &never)).is_err());
        let status_of = |id: i64| db.get_item(id).unwrap().unwrap().status;
        assert_eq!(status_of(item), "fetched");
        assert_eq!(status_of(second), "fetch_failed");
    }

    #[test]
    fn fetch_saves_and_second_run_skips_unless_again() {
        let (db, sid, item) = setup();
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "fetched");
        let (http, _) = fake_repo();
        cmd_fetch(&db, &http, Some(sid), false, None, None).unwrap();
        assert!(http.calls.lock().unwrap().is_empty(), "取得済みは取りに行かない");
        cmd_fetch(&db, &http, Some(sid), true, None, None).unwrap();
        assert!(!http.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn fetch_failure_marks_item_and_returns_error() {
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let (mut http, _) = fake_repo();
        http.routes.clear();
        let sid = db.latest_session_id().unwrap().unwrap();
        assert!(cmd_fetch(&db, &http, Some(sid), false, None, None).is_err());
        assert_eq!(db.list_items(sid).unwrap()[0].status, "fetch_failed");
        // 失敗したものは、次の fetch でやり直せる
        let (http2, _) = fake_repo();
        cmd_fetch(&db, &http2, Some(sid), false, None, None).unwrap();
        assert_eq!(db.list_items(sid).unwrap()[0].status, "fetched");
    }

    fn opts(session: Option<i64>, dry_run: bool, yes: bool, program: &str) -> EvalOpts {
        EvalOpts {
            session, item: None, summary_only: false, dry_run, yes,
            model: Some("m".into()), max_budget_usd: Some(0.5),
            program: program.to_string(), timeout_secs: 20, depth: 1, has_api_key: true,
        }
    }

    /// 評価の対象は、評価の深さに合う取得から作る。精査の取得が無い品目は、「取得が無い」ものとして返す。対象には、深さを持たせる
    #[test]
    fn plan_eval_uses_the_fetch_that_matches_the_depth() {
        let (db, sid, _) = setup();
        let (d1, nf1) = plan_eval(&db, sid, 1).unwrap();
        assert_eq!((d1.len(), nf1.len(), d1[0].depth), (1, 0, 1));
        let (d2, nf2) = plan_eval(&db, sid, 2).unwrap();
        assert!(d2.is_empty(), "精査の取得が無い");
        assert_eq!(nf2.len(), 1);
        // 精査の取得を足すと、精査はそれを使い、一読は、前の取得のまま
        let item = d1[0].item.id;
        let first = db.latest_fetch(item).unwrap().unwrap();
        let files = db.fetch_files(first.id).unwrap();
        let fr = super::super::github::FetchResult { incomplete: false,
            owner: "o".into(), repo: "r".into(), default_branch: first.default_branch.clone(), ref_sha: first.ref_sha.clone(),
            description: None, license: None, topics: vec![], tree_truncated: false, truncated: false,
            files: files.into_iter().chain([super::super::github::FetchedFile { path: "skills/a/SKILL.md".into(), bytes: 5, content: "skill".into() }]).collect(),
            skipped: vec![], listing: vec![], listing_total: 0,
        };
        let second = db.save_fetch_with(item, &fr, true).unwrap();
        let (d2, _) = plan_eval(&db, sid, 2).unwrap();
        assert_eq!((d2.len(), d2[0].fetch_id, d2[0].depth), (1, second, 2));
        assert!(d2[0].prompt.contains("skills/a/SKILL.md"));
        let (d1, _) = plan_eval(&db, sid, 1).unwrap();
        assert_eq!(d1[0].fetch_id, first.id);
        assert!(!d1[0].prompt.contains("skills/a/SKILL.md"));
    }

    #[tokio::test]
    async fn eval_dry_run_never_asks_or_calls_and_shows_prompt() {
        let (db, sid, _) = setup();
        let never = |_: &str| -> Result<bool> { panic!("--dry-run で確認を求めない") };
        // 存在しない実行ファイルを指定しても、--dry-run は何も呼ばない
        cmd_eval(&db, &opts(Some(sid), true, false, "/no/such/claude"), &never).await.unwrap();
        let (targets, not_fetched) = plan_eval(&db, sid, 1).unwrap();
        assert_eq!(targets.len(), 1);
        assert!(not_fetched.is_empty());
        assert!(targets[0].prompt.contains("# demo"));
        assert!(db.latest_evaluation(targets[0].item.id).unwrap().is_none());
    }

    #[tokio::test]
    async fn eval_without_yes_asks_first_and_declining_sends_nothing() {
        let (db, sid, item) = setup();
        let asked = std::cell::Cell::new(0);
        let decline = |_: &str| -> Result<bool> { asked.set(asked.get() + 1); Ok(false) };
        let e = cmd_eval(&db, &opts(Some(sid), false, false, "/no/such/claude"), &decline).await.unwrap_err().to_string();
        assert!(e.contains("中止"), "{e}");
        assert_eq!(asked.get(), 1);
        assert!(db.latest_evaluation(item).unwrap().is_none(), "断ったら、何も記録しない");

        // 端末でない確認は、エラー（--yes を促す）
        let no_tty = |_: &str| -> Result<bool> { bail!("確認が必要です。--yes を付けてください") };
        assert!(cmd_eval(&db, &opts(Some(sid), false, false, "/no/such/claude"), &no_tty).await.is_err());
    }

    #[tokio::test]
    async fn eval_with_yes_skips_confirmation_and_records_failure_for_missing_program() {
        let (db, sid, item) = setup();
        let never = |_: &str| -> Result<bool> { panic!("--yes のとき、確認を求めない") };
        let e = cmd_eval(&db, &opts(Some(sid), false, true, "/no/such/claude"), &never).await.unwrap_err().to_string();
        assert!(e.contains("評価に失敗"), "{e}");
        let row = db.latest_evaluation(item).unwrap().unwrap();
        assert!(!row.ok);
    }

    #[tokio::test]
    async fn eval_with_nothing_fetched_is_an_error() {
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let never = |_: &str| -> Result<bool> { panic!() };
        assert!(cmd_eval(&db, &opts(None, true, false, "claude"), &never).await.is_err());
    }

    #[test]
    fn prompt_hash_is_stable_across_boundary_changes() {
        let (db, sid, _) = setup();
        let (a, _) = plan_eval(&db, sid, 1).unwrap();
        let (b, _) = plan_eval(&db, sid, 1).unwrap();
        assert_eq!(a[0].prompt_hash, b[0].prompt_hash);
    }

    #[test]
    fn report_md_states_inputs_and_flags_unverifiable_quotes() {
        let (db, sid, item) = setup();
        let f = db.latest_fetch(item).unwrap().unwrap();
        let good = serde_json::json!({
            "summary": "デモ", "kind": "library",
            "install": [{"method":"pip","command":"pip install demo","source":"README.md","quote":"このとおりの文は本文に無い"}],
            "requires": {}, "risks": [],
            "injection": {"level": "low", "findings": []}, "unknowns": ["出力形式"]
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 1,
            item_id: item, fetch_id: f.id, model: "m", prompt_hash: "h", schema_version: 1,
            result_json: Some(&good), injection_level: Some("low"), duration_ms: None, cost_usd: None, ok: true, error: None,
        }).unwrap();
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("どの入力で確かめたか"));
        assert!(md.contains("README.md"));
        assert!(md.contains("根拠（引用）を確認できなかった項目: 1 件"), "{md}");
        assert!(md.contains("injection の疑い: low"));
        assert!(md.contains("- 種類: ライブラリ"), "{md}");
        assert!(md.contains("実行はしていません"));
    }

    #[test]
    fn report_json_and_show_and_history_and_list_render() {
        let (db, sid, item) = setup();
        let j = render_report_json(&db, sid).unwrap();
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["items"][0]["repo"], "o/r");
        assert!(v["items"][0]["fetch"]["files"].as_array().unwrap().len() >= 2);
        assert!(render_show(&db, item).unwrap().contains("commit 0123456789abcdef"));
        assert!(render_show(&db, 9999).is_err());
        assert!(render_history(&db, "o/r").unwrap().contains("履歴はありません"));
        assert!(render_list(&db).unwrap().contains("o/r"));
    }

    #[test]
    fn add_can_append_to_a_session_and_remove_hides_an_item_but_keeps_history() {
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["o/a".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        cmd_add(&db, &["o/b".to_string(), "https://github.com/o/c".to_string()], "", Some(sid)).unwrap();
        assert_eq!(db.latest_session_id().unwrap(), Some(sid), "新しいセッションを作らない");
        let repos: Vec<String> = db.list_items(sid).unwrap().into_iter().map(|i| i.repo).collect();
        assert_eq!(repos, vec!["o/a", "o/b", "o/c"]);
        assert!(cmd_add(&db, &["o/d".to_string()], "", Some(999)).is_err(), "無いセッションは、エラー");
        // 外す
        let b = db.list_items(sid).unwrap()[1].id;
        cmd_remove(&db, b).unwrap();
        assert_eq!(db.list_items(sid).unwrap().len(), 2);
        let j: serde_json::Value = serde_json::from_str(&render_plan_json(&db, sid).unwrap()).unwrap();
        assert!(j["items"].as_array().unwrap().iter().all(|i| i["repo"] != "o/b"));
        assert!(render_report_md(&db, sid).unwrap().find("o/b").is_none());
        assert!(cmd_remove(&db, b).is_ok(), "2 回目も、エラーにしない");
        assert!(cmd_remove(&db, 9999).is_err());
        // もう一度登録すると、戻る
        cmd_add(&db, &["o/b".to_string()], "", Some(sid)).unwrap();
        assert_eq!(db.list_items(sid).unwrap().len(), 3);
        // 窓の一覧: 全セッションをまたぐ・新しい順・外したものは出ない
        cmd_add(&db, &["o/z".to_string()], "", None).unwrap(); // 別のセッション
        let sid2 = db.latest_session_id().unwrap().unwrap();
        assert_ne!(sid, sid2);
        let a = db.list_items(sid).unwrap()[0].id;
        cmd_remove(&db, a).unwrap();
        let v: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        let repos: Vec<&str> = v["items"].as_array().unwrap().iter().map(|i| i["repo"].as_str().unwrap()).collect();
        assert_eq!(repos, vec!["o/z", "o/c", "o/b"], "新しい順・外した o/a は出ない");
        assert_eq!(v["latest_session_id"], sid2);
        assert_eq!(v["items"][0]["evaluated"], false);
        assert_eq!(v["items"][0]["status"], "registered");
    }

    #[test]
    fn the_detail_json_carries_root_readmes_japanese_first_and_display_safe() {
        use super::super::github::FetchedFile;
        let file = |path: &str, content: &str| FetchedFile { path: path.into(), bytes: content.len() as u64, content: content.into() };
        let files = [
            file("README.zh.md", "zh"),
            file("README.md", "# a\r\n\u{1b}[2Jb\tc\u{202e}"),
            file("docs/README.ja.md", "below root"),
            file("README.ja.md", "日本語"),
            file("package.json", "{}"),
        ];
        let v = readmes_json(&files);
        let paths: Vec<&str> = v.iter().map(|r| r["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["README.ja.md", "README.md", "README.zh.md"]);
        assert_eq!(v[0]["japanese"], true);
        assert_eq!(v[1]["japanese"], false);
        assert_eq!(v[1]["text"], "# a\n\\x1b[2Jb\tc\\u{202e}");
        // 取得だけで、評価していない品目でも読める
        let (db, _sid, item, _fid) = seeded_without_evaluation();
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert!(d["readmes"][0]["text"].as_str().unwrap().starts_with("# demo"));
    }

    struct SearchHttp {
        status: u16,
        body: &'static str,
        seen: std::sync::Mutex<String>,
    }
    impl HttpGet for SearchHttp {
        fn get(&self, url: &str, _accept: &str, _max: u64) -> Result<crate::trial::github::HttpResponse> {
            *self.seen.lock().unwrap() = url.to_string();
            Ok(crate::trial::github::HttpResponse { status: self.status, body: self.body.as_bytes().to_vec() })
        }
    }

    #[tokio::test]
    async fn translation_asks_first_is_saved_once_and_shown_with_the_detail() {
        use std::os::unix::fs::PermissionsExt;
        let (db, _sid, item, _fid) = seeded_without_evaluation();
        let dir = std::env::temp_dir().join(format!("mrtrial_translate_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("claude");
        let count = dir.join("calls");
        let _ = std::fs::remove_file(&count);
        std::fs::write(&fake, format!("#!/bin/sh\ncat >/dev/null\necho x >> '{}'\necho '{{\"subtype\":\"success\",\"result\":\"# 訳\"}}'\n", count.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = EvalConfig { program: fake.display().to_string(), ..EvalConfig::default() };
        let calls = || std::fs::read_to_string(&count).map(|s| s.lines().count()).unwrap_or(0);

        assert!(cmd_translate(&db, item, "ja", false, true, &cfg, &|_| Ok(false)).await.is_err());
        assert_eq!(calls(), 0, "確認で断れば、呼ばない");
        cmd_translate(&db, item, "ja", false, true, &cfg, &|_| Ok(true)).await.unwrap();
        cmd_translate(&db, item, "ja", true, true, &cfg, &|_| Ok(true)).await.unwrap();
        assert_eq!(calls(), 1, "同じ原文には、再び呼ばない");
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!((v["translations"][0]["lang"].as_str(), v["translations"][0]["text"].as_str()), (Some("ja"), Some("# 訳")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn without_an_api_key_nothing_is_asked_or_called() {
        let (db, sid, _) = setup();
        let never = |_: &str| -> Result<bool> { panic!("キーが無ければ、確認まで進まない") };
        let mut o = opts(Some(sid), false, false, "/no/such/claude");
        o.has_api_key = false;
        assert!(cmd_eval(&db, &o, &never).await.unwrap_err().to_string().contains("ANTHROPIC_API_KEY"));
        // 予定の表示は、キーが無くても出せる
        o.summary_only = true;
        cmd_eval(&db, &o, &never).await.unwrap();

        let (db, _sid, item, _fid) = seeded_without_evaluation();
        let cfg = EvalConfig { program: "/no/such/claude".into(), ..EvalConfig::default() };
        let e = cmd_translate(&db, item, "ja", false, false, &cfg, &never).await.unwrap_err().to_string();
        assert!(e.contains("ANTHROPIC_API_KEY"), "{e}");
    }

    #[test]
    fn preview_reads_only_the_readme_and_handles_missing_and_limits() {
        let (mut http, _) = fake_repo();
        let url = "https://api.github.com/repos/o/r/readme";
        let get = |http: &crate::trial::github::tests::FakeHttp| {
            render_preview_json(http, "o/r").map(|s| serde_json::from_str::<serde_json::Value>(&s).unwrap())
        };
        assert!(get(&http).unwrap()["text"].is_null(), "README が無ければ null");
        http.routes.insert(url.into(), (200, b"# t\r\n\x1b[2Jx".to_vec()));
        http.calls.lock().unwrap().clear();
        assert_eq!(get(&http).unwrap()["text"], "# t\n\\x1b[2Jx");
        assert_eq!(*http.calls.lock().unwrap(), [url], "取るのは README だけ");
        http.routes.insert(url.into(), (403, Vec::new()));
        assert!(get(&http).is_err(), "回数の上限は、エラー");
        assert!(render_preview_json(&http, "https://example.com/o/r").is_err());
    }

    #[test]
    fn short_items_limits_count_length_and_control_characters() {
        let long = "あ".repeat(100);
        let got = short_items(&["a\nb".into(), "  ".into(), "\u{1b}[2J".into(), long, "x".into(), "y".into()], 3);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], "a b");
        assert_eq!(got[1], "\\x1b[2J");
        assert_eq!(got[2].chars().count(), 81);
    }

    fn save_readmes(db: &TryDb, item: i64, files: &[(&str, &str)]) {
        use super::super::github::{FetchResult, FetchedFile};
        let fr = FetchResult { incomplete: false,
            topics: vec![],
            owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "b".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: files.len(),
            listing: files.iter().map(|f| f.0.to_string()).collect(),
            files: files.iter().map(|(p, c)| FetchedFile { path: p.to_string(), bytes: c.len() as u64, content: c.to_string() }).collect(),
            skipped: vec![],
        };
        db.save_fetch(item, &fr).unwrap();
    }

    #[test]
    fn the_display_only_readme_is_never_sent_to_the_evaluation() {
        let (db, sid, item, _fid) = seeded_without_evaluation();
        save_readmes(&db, item, &[("README.md", "ORIGINAL-TEXT"), ("README.ja.md", "DISPLAY-ONLY-TEXT")]);
        let (targets, _) = plan_eval(&db, sid, 1).unwrap();
        assert!(targets[0].prompt.contains("ORIGINAL-TEXT"));
        // ファイル一覧には名前が載る。本文は送らない
        assert!(!targets[0].prompt.contains("DISPLAY-ONLY-TEXT") && !targets[0].prompt.contains("## FILE: README.ja.md"));
    }

    #[test]
    fn two_readmes_put_the_users_language_first() {
        let file = |p: &str| super::super::github::FetchedFile { path: p.into(), bytes: 1, content: "x".into() };
        let got = readmes_json(&[file("README.md"), file("README.fr.md")]);
        assert_eq!(got.iter().map(|v| v["path"].as_str().unwrap()).collect::<Vec<_>>(), ["README.fr.md", "README.md"]);
    }

    #[tokio::test]
    async fn a_changed_readme_is_translated_again_and_a_failure_saves_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let (db, _sid, item, _fid) = seeded_without_evaluation();
        let dir = std::env::temp_dir().join(format!("mrtrial_translate_stale_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("claude");
        let count = dir.join("calls");
        let _ = std::fs::remove_file(&count);
        let script = |body: &str| {
            std::fs::write(&fake, format!("#!/bin/sh\ncat >/dev/null\necho x >> '{}'\n{}\n", count.display(), body)).unwrap();
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let cfg = EvalConfig { program: fake.display().to_string(), ..EvalConfig::default() };
        let calls = || std::fs::read_to_string(&count).map(|s| s.lines().count()).unwrap_or(0);
        let saved = || serde_json::from_str::<serde_json::Value>(&render_item_json(&db, item).unwrap()).unwrap()["translations"].as_array().unwrap().len();

        // 失敗（終了コード・エラーの応答・途中で切れた出力）は、何も残さない
        for body in [
            "echo partial; exit 1",
            r#"echo '{"is_error":true,"result":"x"}'"#,
            r#"echo '{"subtype":"success","result":"half","stop_reason":"max_tokens"}'"#,
        ] {
            script(body);
            assert!(cmd_translate(&db, item, "ja", true, true, &cfg, &|_| Ok(true)).await.is_err(), "{body}");
            assert_eq!(saved(), 0, "{body}");
        }
        // 時間切れも同じ
        script("sleep 5");
        let short = EvalConfig { program: cfg.program.clone(), timeout: std::time::Duration::from_millis(300), ..EvalConfig::default() };
        assert!(cmd_translate(&db, item, "ja", true, true, &short, &|_| Ok(true)).await.is_err());
        assert_eq!(saved(), 0);

        script(r##"echo '{"subtype":"success","result":"# old"}'"##);
        cmd_translate(&db, item, "ja", true, true, &cfg, &|_| Ok(true)).await.unwrap();
        assert_eq!(saved(), 1);
        let before = calls();
        save_readmes(&db, item, &[("README.md", "changed text")]);
        assert_eq!(saved(), 0, "原文が変わったら、古い訳は出さない");
        cmd_translate(&db, item, "ja", true, true, &cfg, &|_| Ok(true)).await.unwrap();
        assert_eq!((calls(), saved()), (before + 1, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_report_never_turns_outside_text_into_images_links_or_html() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        let evil = "![x](https://evil.invalid/a.png) <img src=x> [login](http://evil.invalid) www.evil.invalid";
        let ev = serde_json::json!({
            "summary": evil, "kind": "library", "features": [evil], "start_needs": [evil], "platforms": [evil],
            "install": [], "requires": {},
            "risks": [{"kind": "other", "note": evil, "source": "README.md", "quote": "demo"}],
            "injection": {"level": "none", "findings": []}, "unknowns": [evil]
        })
        .to_string();
        seed_eval(&db, item, fid, Some(&ev), true, None);
        let md = render_report_md(&db, sid).unwrap();
        // 打ち消した記号（`\[` など）を除いて、画像・リンク・HTML の始まりが残っていないこと
        let live = md.replace("\\!", "").replace("\\[", "").replace("\\]", "");
        for bad in ["![", "](", "<img", "https://evil", "http://evil", "www.evil"] {
            assert!(!live.contains(bad), "{bad}: {md}");
        }
        assert!(md.contains("evil.invalid"), "文章そのものは、読める形で残る");
    }

    /// 精査の足すもの: `report` に一覧が出る（外の文字列は、画像・リンク・HTML にならない）。引用を確認できないものは、根拠の確認の欄に出る。窓用の JSON には、深さと一覧が入る
    #[test]
    fn components_are_shown_in_the_report_and_the_item_json_and_unverified_ones_are_flagged() {
        let (db, sid, item, fid) = seeded_without_evaluation();
        let evil = "![x](https://evil.invalid/a.png) <img src=x>";
        let ev = serde_json::json!({
            "summary": "s", "kind": "plugin", "features": [], "start_needs": [], "platforms": [],
            "install": [], "requires": {}, "risks": [],
            "injection": {"level": "none", "findings": []}, "unknowns": [],
            "components": [
                {"kind": "skill", "name": evil, "source": "README.md", "quote": "demo"},
                {"kind": "mcp_server", "name": "ghost", "source": "README.md", "quote": "this text is not in the readme"}
            ]
        })
        .to_string();
        db.add_evaluation(&NewEvaluation { depth: 2, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 4,
            result_json: Some(&ev), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("含まれるコンポーネント") && md.contains("ghost"), "{md}");
        let live = md.replace("\\!", "").replace("\\[", "").replace("\\]", "");
        for bad in ["![", "](", "<img", "https://evil"] {
            assert!(!live.contains(bad), "{bad}: {md}");
        }
        assert!(md.contains("components[1]") && !md.contains("components[0]"), "引用を確認できないのは、ghost だけ: {md}");
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        let e = &v["evaluation"];
        assert_eq!(e["depth"], 2);
        assert_eq!(e["components"].as_array().unwrap().len(), 2);
        assert_eq!(e["components"][1]["kind"], "mcp_server");
    }

    #[test]
    fn the_url_and_how_to_stop_come_after_the_log() {
        let m = ready_message("http://127.0.0.1:8000/", "first\nlast\x1b[2J", 600);
        let (log, url, stop) = (m.find("| last").unwrap(), m.find("http://127.0.0.1:8000/").unwrap(), m.find("Enter か Ctrl-C").unwrap());
        assert!(log < url && url < stop && !m.contains('\x1b'), "{m}");
        assert!(m.ends_with("（上限 600 秒）\n"), "{m}");
    }

    #[test]
    fn serve_hints_offer_readme_ports_and_the_last_input_that_answered() {
        assert_eq!(readme_ports("open http://localhost:8000/ then 127.0.0.1:3000, localhost:8000/admin, 0.0.0.0:0/0"), vec![8000, 3000]);
        let (db, _sid, item, _fid) = seeded_without_evaluation();
        let run = |port: u16, extra: &[&str], ready: bool| {
            let id = db.create_run(&crate::trial::db::NewRun { item_id: item, evaluation_id: None, backend: "fake", image: "i", approval_hash: "h" }).unwrap();
            db.mark_serve(id, port).unwrap();
            db.set_serve_input(id, port, &extra.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
            if ready {
                db.mark_ready(id, 5).unwrap();
            }
        };
        assert_eq!(db.last_served_input(item).unwrap(), None);
        run(8000, &["web", "--host", "0.0.0.0"], true);
        run(9000, &["--wrong"], false); // 応答が無かった入力は、候補にしない
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(v["serve_hints"]["previous"], serde_json::json!({"port": 8000, "args": "web --host 0.0.0.0"}));
    }

    #[test]
    fn serve_hints_take_the_ports_from_the_fetched_readme() {
        use super::super::github::{FetchResult, FetchedFile};
        let (db, _sid, item, _fid) = seeded_without_evaluation();
        let readme = "# demo\n\nOpen http://localhost:8000/ in your browser.\n";
        db.save_fetch(item, &FetchResult { incomplete: false,
            topics: vec![],
            owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "b".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1,
            listing: vec!["README.md".into()],
            files: vec![FetchedFile { path: "README.md".into(), bytes: readme.len() as u64, content: readme.into() }],
            skipped: vec![],
        }).unwrap();
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(v["serve_hints"]["ports"], serde_json::json!([8000]));
    }

    #[test]
    fn english_messages_and_a_script_that_keeps_the_language() {
        crate::lang::test_english(true);
        let (db, sid, _item, _fid) = seeded_without_evaluation();
        let md = render_report_md(&db, sid).unwrap();
        let dir = std::env::temp_dir().join(format!("mrtrial_launch_en_{}", std::process::id()));
        let script = write_launch_script(&dir, std::path::Path::new("/opt/mrtrial"), None, 1, &[0]).unwrap();
        let body = std::fs::read_to_string(&script).unwrap();
        crate::lang::test_english(false);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(md.contains("# Trial report") && md.contains("Evaluation: not yet"), "{md}");
        assert!(body.starts_with("#!/bin/zsh\n# MrTrial: run in isolation"), "{body}");
        assert!(body.contains("export MRTRIAL_LANG=en\nprintf '\\033[H\\033[2J\\033[3J'\n'/opt/mrtrial' run 1 --pick 0\n"), "{body}");
        assert!(!body.replace("\\033", "").contains('\\'), "{body}");
    }

    #[test]
    fn search_encodes_the_query_marks_registered_and_drops_odd_names() {
        let (db, _sid, _item, _fid) = seeded_without_evaluation(); // o/r が登録済み
        let http = SearchHttp {
            status: 200,
            body: r#"{"items":[{"full_name":"o/r","html_url":"https://evil.invalid/","description":"a\u001b[2J","stargazers_count":5,"language":"Rust","pushed_at":"2026-01-02T00:00:00Z"},{"full_name":"a/b/c"},{"full_name":"x/y","description":null}]}"#,
            seen: Default::default(),
        };
        let v: serde_json::Value = serde_json::from_str(&render_search_json(&db, &http, " topic:cli a&b=# ").unwrap()).unwrap();
        assert!(http.seen.lock().unwrap().ends_with("search/repositories?per_page=20&q=topic%3Acli%20a%26b%3D%23"));
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "owner/repo でない名前は、落とす");
        assert_eq!((items[0]["repo"].as_str(), items[0]["registered"].as_bool()), (Some("o/r"), Some(true)));
        assert_eq!(items[0]["url"], "https://github.com/o/r", "返ってきた URL は使わない");
        assert_eq!(items[0]["description"], "a\\x1b[2J");
        assert_eq!(items[1]["registered"], false);
        // 空・改行は、通信する前に断る。回数の上限は、理由が読める
        let http = SearchHttp { status: 403, body: "{}", seen: Default::default() };
        assert!(render_search_json(&db, &http, "  ").is_err());
        assert!(render_search_json(&db, &http, "a\nb").is_err());
        assert!(http.seen.lock().unwrap().is_empty());
        assert!(render_search_json(&db, &http, "x").unwrap_err().to_string().contains("回数上限"));
    }

    #[test]
    fn similar_query_prefers_topics_then_description_words() {
        use crate::trial::github::similar_query;
        let topics = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(similar_query(&topics(&["aws", "Bad Topic", "drift", "x"]), Some("d"), "n"), "topic:aws topic:drift");
        assert_eq!(similar_query(&[], Some("The tool for `terraform plan`: no changes."), "n"), "terraform plan");
        assert_eq!(similar_query(&[], Some("日本語だけ"), "name"), "name");
        assert_eq!(similar_query(&[], None, "name"), "name");
    }

    #[test]
    fn launch_script_passes_the_window_input_as_one_quoted_argument() {
        let dir = std::env::temp_dir().join(format!("mrtrial_launch_serve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exe = std::path::PathBuf::from("/opt/mrtrial");
        // 窓で入力された文字列に、シェルの特殊文字が入っていても、1 つの引数のまま
        for evil in ["web --host 0.0.0.0 --no-browser", "x; rm -rf ~", "$(touch /tmp/pwned) `id`", "a'b\"c", "--host=0.0.0.0 && echo hi"] {
            let ls = LaunchServe { port: 8000, args: evil.to_string() };
            let p = write_launch_script_serve(&dir, &exe, None, 7, &[0], Some(&ls)).unwrap();
            let body = std::fs::read_to_string(&p).unwrap();
            assert!(body.contains(" run 7 --pick 0 --serve 8000 --serve-args '"), "{body}");
            // 引用した部分だけを、本物のシェルに渡して、元の 1 つの文字列に戻ることを確かめる
            let line = body.lines().find(|l| l.contains("--serve-args")).unwrap();
            let quoted = &line[line.find("--serve-args ").unwrap() + "--serve-args ".len()..];
            let out = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {}", quoted)).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), evil, "{quoted}");
            assert!(!std::path::Path::new("/tmp/pwned").exists());
        }
        // 引数が空なら、--serve-args を付けない
        let ls = LaunchServe { port: 8000, args: "  ".into() };
        let p = write_launch_script_serve(&dir, &exe, None, 7, &[0], Some(&ls)).unwrap();
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(body.contains("--serve 8000") && !body.contains("--serve-args"), "{body}");
        // サーバー型でなければ、何も足さない
        let p = write_launch_script_serve(&dir, &exe, None, 7, &[0], None).unwrap();
        assert!(!std::fs::read_to_string(&p).unwrap().contains("--serve"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cmd_launch_script_rejects_bad_serve_input_before_creating_a_file() {
        let (db, _sid, item, _fid) = seeded();
        let dbp = std::env::temp_dir().join(format!("mrtrial_launch_bad_{}", std::process::id())).join("try.db");
        let dir = dbp.parent().unwrap().join("launch");
        for ls in [LaunchServe { port: 0, args: "".into() }, LaunchServe { port: 8000, args: "a\nb".into() }, LaunchServe { port: 8000, args: "a\u{1b}[2Jb".into() }] {
            assert!(cmd_launch_script(&db, &dbp, true, item, &[0], Some(&ls)).is_err(), "{ls:?}");
        }
        assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none(), "ファイルを作らない");
        let ok = LaunchServe { port: 8000, args: "web --host 0.0.0.0".into() };
        let p = cmd_launch_script(&db, &dbp, true, item, &[0], Some(&ok)).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("--serve 8000 --serve-args 'web --host 0.0.0.0'"));
        let _ = std::fs::remove_dir_all(dbp.parent().unwrap());
    }

    #[test]
    fn a_running_server_already_shows_that_it_replied() {
        let (db, _sid, item, _fid) = seeded();
        let id = db.create_run(&crate::trial::db::NewRun { item_id: item, evaluation_id: None, backend: "b", image: "img", approval_hash: "h" }).unwrap();
        db.start_run(id, "mrtrial-live", None).unwrap();
        db.mark_serve(id, 18081).unwrap();
        db.mark_ready(id, 9803).unwrap();
        // 終了の記録の前に読む
        let row = db.get_run(id).unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.ready_ms), ("running", Some(9803)));
        let listed: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        assert_eq!(listed["items"][0]["runs"][0]["ready_ms"], 9803);
    }

    #[test]
    fn the_detail_json_carries_runs_newest_first_with_display_safe_text() {
        let (db, _sid, item, _fid) = seeded();
        let none: Vec<serde_json::Value> = serde_json::from_str::<serde_json::Value>(&render_item_json(&db, item).unwrap()).unwrap()["runs"].as_array().unwrap().clone();
        assert!(none.is_empty());
        let mk = |status: &str, error: Option<&str>, cleanup: &str| {
            let id = db.create_run(&crate::trial::db::NewRun { item_id: item, evaluation_id: None, backend: "b", image: "img", approval_hash: "h" }).unwrap();
            db.start_run(id, &format!("mrtrial-{id}"), None).unwrap();
            db.finish_run(id, status, error, None, cleanup).unwrap();
            id
        };
        let a = mk("ok", None, "deleted");
        db.mark_serve(a, 18080).unwrap();
        db.mark_ready(a, 9803).unwrap();
        db.finish_serve(a, Some(9803), "server log line\n", "user").unwrap();
        let evil = "\u{1b}[2J✓ 成功\rfake";
        let b = mk("failed", Some("1 番目のコマンドが、終了コード 1 で終わりました"), "leftover");
        db.add_run_command(b, 0, &["pip".to_string(), "install".to_string(), "x y".to_string()], Some(1), false, 1200, "", evil).unwrap();
        let v: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        let runs = v["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["id"], b, "新しい順");
        assert_eq!((runs[1]["mode"].as_str(), runs[1]["published_port"].as_i64(), runs[1]["ready_ms"].as_i64(), runs[1]["stop_reason"].as_str()), (Some("serve"), Some(18080), Some(9803), Some("user")));
        assert_eq!((runs[0]["status"].as_str(), runs[0]["cleanup"].as_str(), runs[0]["mode"].as_str()), (Some("failed"), Some("leftover"), Some("direct")));
        assert_eq!(runs[0]["container"], format!("mrtrial-{b}"));
        let c = &runs[0]["commands"][0];
        assert_eq!((c["display"].as_str(), c["exit_code"].as_i64(), c["duration_ms"].as_i64()), (Some("pip install 'x y'"), Some(1), Some(1200)));
        // 窓に出す文字列は、制御文字が見える形になる。DB の記録は、生のまま
        let shown = c["stderr_tail"].as_str().unwrap();
        assert!(!shown.contains('\x1b') && !shown.contains('\r') && shown.contains("\\x1b[2J") && shown.contains("成功"), "{shown:?}");
        assert!(db.list_run_commands(b).unwrap()[0].stderr_tail.contains('\x1b'));
    }

    #[test]
    fn launch_script_quotes_paths_runs_nothing_and_cleans_itself_up() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mrtrial_launch_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 空白と単一引用符を含むパス（引用の確認）
        let exe = std::path::PathBuf::from("/opt/my apps/it's/mrtrial");
        let db = std::path::PathBuf::from("/Users/x y/db's/try.db");
        let p = write_launch_script(&dir, &exe, Some(&db), 7, &[0, 2]).unwrap();
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(body.starts_with("#!/bin/zsh\n"));
        assert!(body.contains(r#"'/opt/my apps/it'\''s/mrtrial' --db '/Users/x y/db'\''s/try.db' run 7 --pick 0,2"#), "{body}");
        assert!(body.contains("rm -f -- \"$0\""), "自分で消える");
        assert!(!body.contains("--yes"), "承認を省く口は、作らない");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o700);
        // 空の番号は、エラー
        assert!(write_launch_script(&dir, &exe, None, 7, &[]).is_err());
        // db 指定なしなら、--db を付けない
        let p2 = write_launch_script(&dir, &exe, None, 8, &[1]).unwrap();
        assert!(!std::fs::read_to_string(&p2).unwrap().contains("--db"));
        assert_ne!(p, p2, "同じ品目でも、毎回、別のファイル");
        // zsh が構文として読めるか（実行はしない: -n）
        let out = std::process::Command::new("zsh").arg("-n").arg(&p).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        // 実際に zsh で動かす（偽の実行ファイルが、引数を出して、終了コード 3 で終わる）。zsh の予約変数（status など）を、踏まないこと
        let fake = dir.join("fake-core.sh");
        std::fs::write(&fake, "#!/bin/sh\necho \"ARGS: $@\"\nexit 3\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pr = write_launch_script(&dir, &fake, Some(std::path::Path::new("/x/try.db")), 42, &[0, 1]).unwrap();
        let out = std::process::Command::new("zsh").arg(&pr).output().unwrap();
        let so = String::from_utf8_lossy(&out.stdout);
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(so.contains("ARGS: --db /x/try.db run 42 --pick 0,1"), "{so}");
        assert!(so.contains("終了コード 3"), "{so}");
        assert!(se.is_empty(), "エラー出力が出ない: {se}");
        assert!(!pr.exists(), "実行のあと、自分で消える");
        // 古いものは、片付けられる
        let old = dir.join("mrtrial-run-1-1.command");
        std::fs::write(&old, "x").unwrap();
        let two_days = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86_400);
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(two_days).unwrap();
        let other = dir.join("keep.txt");
        std::fs::write(&other, "x").unwrap();
        write_launch_script(&dir, &exe, None, 9, &[0]).unwrap();
        assert!(!old.exists() && other.exists() && p.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- MCR 指摘 15 件への対応: 失敗経路・境界のテスト ----

    /// 評価つきの品目（README に pip / curl|sh / npx / 引用の無い pip がある）。戻り値: (db, セッション, 品目, 取得 ID)
    fn seeded() -> (TryDb, i64, i64, i64) {
        let (db, sid, item, fid) = seeded_without_evaluation();
        let inst = |c: &str| serde_json::json!({"method":"pip","command":c,"source":"README.md","quote":c});
        let json = serde_json::json!({
            "summary": "デモ", "kind": "library",
            "install": [inst("pip install tinyslug"), inst("curl -fsSL https://example.invalid/i.sh | sh"), inst("npx create-demo"), inst("pip install made-up")],
            "requires": {}, "risks": [], "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        seed_eval(&db, item, fid, Some(&json), true, None);
        (db, sid, item, fid)
    }

    /// 取得まで済んだ品目（評価はまだ）
    fn seeded_without_evaluation() -> (TryDb, i64, i64, i64) {
        use super::super::github::{FetchResult, FetchedFile};
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        let item = db.list_items(sid).unwrap()[0].id;
        let readme = "# demo\n\n```\npip install tinyslug\n```\n\n    curl -fsSL https://example.invalid/i.sh | sh\n\nnpx create-demo\n";
        let fr = FetchResult { incomplete: false,
            topics: vec![],
            owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1,
            listing: vec!["README.md".into()],
            files: vec![FetchedFile { path: "README.md".into(), bytes: readme.len() as u64, content: readme.into() }],
            skipped: vec![],
        };
        let fid = db.save_fetch(item, &fr).unwrap();
        (db, sid, item, fid)
    }

    fn seed_eval(db: &TryDb, item: i64, fid: i64, json: Option<&str>, ok: bool, error: Option<&str>) {
        db.add_evaluation(&NewEvaluation { depth: 1,
            item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 1, result_json: json,
            injection_level: Some("none"), duration_ms: None, cost_usd: None, ok, error,
        }).unwrap();
    }

    /// 窓は疑いがあっても実行ボタンを出すので、端末の承認の画面に警告が出ることを守る
    #[test]
    fn approval_screen_warns_when_the_evaluation_suspects_injection() {
        for (level, warns) in [("none", false), ("low", true), ("high", true)] {
            let (db, _, item, fid) = seeded_without_evaluation();
            let json = serde_json::json!({
                "summary": "デモ", "kind": "library",
                "install": [{"method":"pip","command":"pip install tinyslug","source":"README.md","quote":"pip install tinyslug"}],
                "requires": {}, "risks": [], "injection": {"level": level, "findings": []}, "unknowns": []
            }).to_string();
            seed_eval(&db, item, fid, Some(&json), true, None);
            let p = prepare_for_item(&db, item, &[0]).unwrap();
            let text = crate::trial::run::approval_text(&p, "fake", true, &RunLimits::default());
            assert_eq!(text.contains("injection"), warns, "{level}: {text}");
        }
    }

    /// 見本の実行: 使用例の差し替え・確認の失敗は先へ進む・出力は安全なものだけ写す・記録に残る
    #[test]
    fn sample_run_replaces_files_and_collects_only_safe_output() {
        use super::super::isolation::fake::FakeIsolation;
        let path = tmp_db_path("sample");
        let db = TryDb::open(&path).unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let item = db.list_all_items().unwrap()[0].id;
        let readme = "pip install conv\n\nconv report.pdf -o result.md\n";
        let fr = super::super::github::FetchResult { incomplete: false,
            topics: vec![], owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1, listing: vec!["README.md".into()],
            files: vec![super::super::github::FetchedFile { path: "README.md".into(), bytes: readme.len() as u64, content: readme.into() }],
            skipped: vec![],
        };
        let fid = db.save_fetch(item, &fr).unwrap();
        let json = serde_json::json!({
            "summary": "デモ", "kind": "cli",
            "install": [{"method":"pip","command":"pip install conv","source":"README.md","quote":"pip install conv"}],
            "usage": [{"command":"conv report.pdf -o result.md","source":"README.md","quote":"conv report.pdf -o result.md","input":"report.pdf","input_kind":"pdf","output":"result.md","needs_api_key":false,"needs_gpu":false}],
            "requires": {}, "risks": [], "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 1, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 3, result_json: Some(&json), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();

        let iso = FakeIsolation::new();
        {
            let mut st = iso.state.lock().unwrap();
            st.writes = vec![("result.md".into(), "# done".into()), ("run.command".into(), "x".into())];
            st.script = [FakeIsolation::ok(""), FakeIsolation::exit(1, "no module"), FakeIsolation::ok("usage"), FakeIsolation::ok("")].into();
        }
        let asked = std::cell::RefCell::new(String::new());
        let report = cmd_run_sample(&db, item, &[0], &[], &iso, &RunLimits::default(), &|t: &str| { *asked.borrow_mut() = t.to_string(); Ok(true) }).unwrap();
        assert_eq!((report.status.as_str(), report.executed), ("ok", 4), "確認の失敗では止まらない: {:?}", report.error);
        assert!(asked.borrow().contains("conv /trial/in/sample.pdf -o /trial/out/result.md"), "{}", asked.borrow());
        assert!(asked.borrow().contains("sample.pdf"));
        let id = report.run_id.unwrap();
        assert_eq!(db.get_run(id).unwrap().unwrap().mode, "sample");
        let rec: super::super::sample::SampleRecord = serde_json::from_str(&db.sample_record(id).unwrap().unwrap()).unwrap();
        assert_eq!(rec.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["result.md"]);
        assert_eq!(rec.skipped, ["run.command"]);
        assert!(!std::path::Path::new(&rec.dir).with_file_name("work").exists(), "作業フォルダは残さない");
        assert!(render_sample_result(&db, id).unwrap().contains("# done"));
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(d["evaluation"]["sample"]["ok"], true);
        assert_eq!(d["runs"][0]["sample"]["files"][0]["preview"], "# done");

        // 番号違いは実行しない
        assert!(cmd_run_sample(&db, item, &[1], &[], &iso, &RunLimits::default(), &|_| panic!()).is_err());
        // 端末を開くファイルにも --sample が入る
        let script = cmd_launch_sample_script(&db, &path, true, item, &[0]).unwrap();
        assert!(std::fs::read_to_string(&script).unwrap().contains(" --pick 0 --sample\n"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 見本の実行ができる品目（`pip install conv` と `conv report.pdf -o result.md`）
    fn sample_item(tag: &str) -> (TryDb, i64, PathBuf) {
        sample_item_with(tag, "conv")
    }

    /// 入れるパッケージ名を変えられる版（窓の目視・実機の試験で、実在する小さなパッケージを使うため）
    fn sample_item_with(tag: &str, pkg: &str) -> (TryDb, i64, PathBuf) {
        let path = tmp_db_path(tag);
        let db = TryDb::open(&path).unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let item = db.list_all_items().unwrap()[0].id;
        let readme = format!("pip install {pkg}\n\n{pkg} report.pdf -o result.md\n");
        let fr = super::super::github::FetchResult { incomplete: false,
            topics: vec![], owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1, listing: vec!["README.md".into()],
            files: vec![super::super::github::FetchedFile { path: "README.md".into(), bytes: readme.len() as u64, content: readme.clone() }],
            skipped: vec![],
        };
        let fid = db.save_fetch(item, &fr).unwrap();
        let json = serde_json::json!({
            "summary": "デモ", "kind": "cli",
            "install": [{"method":"pip","command":format!("pip install {pkg}"),"source":"README.md","quote":format!("pip install {pkg}")}],
            "usage": [{"command":format!("{pkg} report.pdf -o result.md"),"source":"README.md","quote":format!("{pkg} report.pdf -o result.md"),"input":"report.pdf","input_kind":"pdf","output":"result.md","needs_api_key":false,"needs_gpu":false}],
            "requires": {}, "risks": [], "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 1, item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 3, result_json: Some(&json), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
        (db, item, path)
    }

    fn record_of(db: &TryDb, run: i64) -> super::super::sample::SampleRecord {
        serde_json::from_str(&db.sample_record(run).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn output_is_not_copied_while_the_container_is_still_there() {
        use super::super::isolation::fake::FakeIsolation;
        let (db, item, path) = sample_item("leftover");
        let iso = FakeIsolation::new();
        {
            let mut st = iso.state.lock().unwrap();
            st.writes = vec![("result.md".into(), "# done".into())];
            st.leak_on_delete = true;
        }
        let limits = RunLimits { cleanup_retry_wait: std::time::Duration::from_millis(1), ..RunLimits::default() };
        let report = cmd_run_sample(&db, item, &[0], &[], &iso, &limits, &|_| Ok(true)).unwrap();
        assert_eq!((report.status.as_str(), report.cleanup.as_str()), ("failed", "leftover"));
        let rec = record_of(&db, report.run_id.unwrap());
        assert!(rec.files.is_empty() && rec.copy_error.is_some(), "{rec:?}");
        assert!(std::path::Path::new(&rec.dir).with_file_name("work").join("result.md").exists());
        assert!(render_sample_result(&db, report.run_id.unwrap()).unwrap().contains("写せませんでした"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 見本のフォルダを作れないとき（置き場の名前が、普通のファイル）: エラーを返し、記録は「失敗・片付け済み」。
    /// コンテナもネットワークも、作らない
    #[test]
    fn when_the_sample_folder_cannot_be_created_the_run_is_failed_and_nothing_is_created() {
        use super::super::isolation::fake::FakeIsolation;
        let (db, item, path) = sample_item("nofolder");
        std::fs::write(path.with_file_name("sample-runs"), "ふつうのファイル").unwrap();
        let iso = FakeIsolation::new();
        let err = cmd_run_sample(&db, item, &[0], &[], &iso, &RunLimits::default(), &|_| Ok(true)).unwrap_err();
        assert!(format!("{err:#}").contains("見本のフォルダを作れませんでした") || format!("{err:#}").contains("Could not create the sample folders"), "{err:#}");
        let runs = db.list_runs(item).unwrap();
        assert_eq!(runs.len(), 1, "実行の記録は、1 つだけ作られる");
        let r = db.get_run(runs[0]).unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("failed", "deleted"), "「実行中」のまま残さない");
        assert!(r.finished_at.is_some() && r.error.is_some(), "{r:?}");
        let calls = iso.state.lock().unwrap().calls.clone();
        assert!(!calls.iter().any(|c| c.starts_with("network-create") || c.starts_with("create")), "コンテナもネットワークも作らない: {calls:?}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 見本の実行の段: インストールの段だけ、環境変数を渡して中継を開ける。動かす段（確認と使用例）は、環境変数を渡さず、
    /// 中継の許可も空にする（動かす段から、中継のアドレスへつないでも、許可していた名前が拒否され、記録に残る）。
    /// **`uvx` を押しても、動かす段に `uvx` のコマンドが無ければ（pip で入れて直接動かす見本）、閉じる**
    #[test]
    fn the_way_out_is_closed_for_the_run_phase_of_a_sample_run_even_when_uvx_is_pressed() {
        use super::super::egress::Tool;
        use super::super::isolation::fake::FakeIsolation;
        use std::io::{Read, Write};
        let run = |tools: &[Tool], tag: &str| {
            let (db, item, path) = sample_item(tag);
            let iso = FakeIsolation::new();
            let seen: std::sync::Arc<std::sync::Mutex<Option<std::net::SocketAddr>>> = Default::default();
            let (seen2, closed_replies) = (seen.clone(), std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new())));
            let replies = closed_replies.clone();
            iso.state.lock().unwrap().on_exec = Some(std::sync::Arc::new(move |addr| {
                if let Some(a) = addr {
                    *seen2.lock().unwrap() = Some(a);
                    return;
                }
                // 環境変数が無い段: コンテナの中のコードが、アドレスを自分で探して、直接つないだつもり
                let Some(a) = *seen2.lock().unwrap() else { return };
                let mut s = std::net::TcpStream::connect(a).unwrap();
                s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                s.write_all(b"CONNECT pypi.org:443 HTTP/1.1\r\n\r\n").unwrap();
                let mut b = Vec::new();
                let _ = s.read_to_end(&mut b);
                replies.lock().unwrap().push(String::from_utf8_lossy(&b).lines().next().unwrap_or("").to_string());
            }));
            let prepared = prepare_sample(&db, item, &[0]).unwrap().with_egress(tools);
            let report = execute(&db, &iso, &prepared, &RunLimits::default(), &|_| Ok(true)).unwrap();
            let proxies = iso.state.lock().unwrap().exec_proxies.iter().map(|p| p.is_some()).collect::<Vec<_>>();
            let rec = db.run_egress(report.run_id.unwrap()).unwrap();
            let replies = closed_replies.lock().unwrap().clone();
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
            (report.status, proxies, rec, replies)
        };
        // pip だけ: インストール（1 つ目）だけ渡し、確認 2 つと使用例では渡さない。許可は空で、拒否が 3 回残る
        let (status, proxies, rec, replies) = run(&[Tool::Pip], "phase_pip");
        assert_eq!(status, "ok");
        assert_eq!(proxies, [true, false, false, false]);
        assert_eq!(replies, ["HTTP/1.1 403 Forbidden"; 3]);
        let rec = rec.unwrap();
        let e = rec.entries.iter().find(|e| e.host == "pypi.org").expect("動かす段の試みが、記録に残る");
        assert_eq!((e.verdict.as_str(), e.count), ("deny", 3));
        // uvx も押した（見本は pip で入れて、conv を直接動かす。uvx は使わない）: pip だけのときと同じく、動かす段は閉じる
        let (status, proxies, rec, replies) = run(&[Tool::Pip, Tool::Uvx], "phase_uvx");
        assert_eq!(status, "ok");
        assert_eq!(proxies, [true, false, false, false], "uvx を押しただけでは、動かす段に環境変数を渡さない");
        assert_eq!(replies, ["HTTP/1.1 403 Forbidden"; 3]);
        let e = rec.unwrap().entries.into_iter().find(|e| e.host == "pypi.org" && e.verdict == "deny").expect("動かす段の試みが、拒否として残る");
        assert_eq!(e.count, 3);
    }

    /// 窓が実際に呼ぶ入口（`launch-script … --allow pip`）を、コマンドの分岐ごと通す。
    /// 分岐から `add_allow_to_script` の呼び出しが消えると、窓で押した道具が効かず、インストールが失敗する
    #[tokio::test]
    async fn the_launch_script_entry_point_writes_the_pressed_tools_into_the_file() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct W {
            #[command(subcommand)]
            c: TryCmd,
        }
        let (db, item, path) = sample_item("entry_allow");
        drop(db);
        let launch_dir = path.parent().unwrap().join("launch");
        let newest = || {
            let mut v: Vec<_> = std::fs::read_dir(&launch_dir).unwrap().map(|e| e.unwrap().path()).collect();
            v.sort_by_key(|p| std::fs::metadata(p).unwrap().modified().unwrap());
            std::fs::read_to_string(v.last().expect("起動用ファイルができている")).unwrap()
        };
        let id = item.to_string();
        for (argv, want, absent) in [
            (vec!["x", "launch-script", id.as_str(), "--pick", "0", "--allow", "pip"], "--pick 0 --allow pip", ""),
            (vec!["x", "launch-script", id.as_str(), "--pick", "0", "--allow", "pip,npm", "--sample"], "--allow pip,npm --sample", ""),
            (vec!["x", "launch-script", id.as_str(), "--pick", "0"], "--pick 0", "--allow"),
        ] {
            let cmd = W::try_parse_from(argv.clone()).unwrap().c;
            let (http, _) = fake_repo();
            run_with(TryArgs { db: Some(path.clone()), cmd }, &http).await.unwrap();
            let body = newest();
            assert!(body.contains(want), "{argv:?}\n{body}");
            if !absent.is_empty() {
                assert!(!body.contains(absent), "付けないときは、--allow を足さない\n{body}");
            }
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// サーバー起動の入口（`cmd_run_serve`）に渡した指定が、承認の文と、実行の中継に届く。
    /// 入口で指定が落ちると、許可したはずの通信がすべて失敗する（準備の内容へ直接足すテストでは、気づけない）
    #[test]
    fn the_serve_entry_point_passes_the_pressed_tools_to_the_approval_and_the_proxy() {
        use super::super::isolation::fake::FakeIsolation;
        use super::super::run::StopReason;
        let (db, item, path) = sample_item("serve_entry");
        let iso = FakeIsolation::new();
        let probe = |_: u16| true;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: std::time::Duration| StopReason::User;
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let run = |allow: &[Tool]| {
            let seen: std::cell::RefCell<String> = Default::default();
            let confirm = |t: &str| -> Result<bool> { *seen.borrow_mut() = t.to_string(); Ok(true) };
            cmd_run_serve(&db, item, &[0], allow, 8000, &[], &iso, &RunLimits::default(), &confirm, &hooks).unwrap();
            let text = seen.borrow().clone();
            text
        };
        let text = run(&[Tool::Pip]);
        assert!(text.contains("中継の宛先") && text.contains("pip … pypi.org / files.pythonhosted.org"), "{text}");
        {
            let st = iso.state.lock().unwrap();
            assert!(st.exec_proxies.iter().chain(st.background_proxies.iter()).any(|p| p.is_some()), "exec か、サーバーの起動に、中継の宛先が渡る: {:?} {:?}", st.exec_proxies, st.background_proxies);
        }
        iso.state.lock().unwrap().exec_proxies.clear();
        iso.state.lock().unwrap().background_proxies.clear();
        let text = run(&[]);
        {
            let st = iso.state.lock().unwrap();
            assert!(st.exec_proxies.iter().chain(st.background_proxies.iter()).all(|p| p.is_none()), "指定なしでは、宛先を渡さない");
        }
        assert!(!text.contains("中継の宛先") && text.contains("指定したもの以外はすべて閉じられます"), "指定しなければ、中継は出ない\n{text}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 入れるコマンドが 2 つの見本の実行: 閉じるのは、2 つ目のインストールが終わってから（1 つ目の直後ではない）。
    /// 中継の宛先は最初の 2 回だけ渡り、承認の画面に「コマンド 1〜2」と「3 以降」が出る
    #[test]
    fn with_two_install_commands_the_way_out_stays_open_until_both_have_run() {
        use super::super::egress::Tool;
        use super::super::isolation::fake::FakeIsolation;
        let (db, item, path) = sample_item("two_installs");
        let (sp, root) = sample_plan_and_root(&db, item).unwrap();
        let mut p = prepare_for_item(&db, item, &[0]).unwrap();
        p.commands.push(["pip", "install", "other"].iter().map(|s| s.to_string()).collect());
        p.displays.push("pip install other".into());
        p.cautions.push(vec![]);
        let p = p.with_sample(&sp, root).with_egress(&[Tool::Pip]);
        assert_eq!(p.sample.as_ref().unwrap().checks.start, 2, "動かす段の始まりは、インストールの数");
        assert_eq!(p.commands.len(), 5);
        let iso = FakeIsolation::new();
        let shown: std::sync::Arc<std::sync::Mutex<String>> = Default::default();
        let s2 = shown.clone();
        let report = execute(&db, &iso, &p, &RunLimits::default(), &move |t| { *s2.lock().unwrap() = t.to_string(); Ok(true) }).unwrap();
        assert_eq!(report.status, "ok", "{:?}", report.error);
        let proxies = iso.state.lock().unwrap().exec_proxies.iter().map(|x| x.is_some()).collect::<Vec<_>>();
        assert_eq!(proxies, [true, true, false, false, false], "インストール 2 つだけ、宛先が渡る");
        let text = shown.lock().unwrap().clone();
        assert!(text.contains("インストールの段（コマンド 1〜2）だけ開け、動かす段（コマンド 3 以降）は、閉じます"), "{text}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 動かす段に **本当に** `uvx` のコマンドがあるときだけ、PyPI の 2 ホストが開いたままになる。
    /// `uvx` を npm・GitHub と一緒に押しても、動かす段（2 つ目以降の exec）で npm・GitHub へは拒否される。
    /// PyPI が開いていることは、`pypi.org:22` の拒否の理由が「許可リストにない」ではなく、ポートの制限になることで確かめる（外へは、つながない）
    #[test]
    fn with_a_real_uvx_command_in_the_run_phase_only_the_pypi_hosts_stay_open() {
        use super::super::egress::Tool;
        use super::super::isolation::fake::FakeIsolation;
        use std::io::{Read, Write};
        let (db, item, path) = sample_item("uvx_pypi_only");
        let iso = FakeIsolation::new();
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let replies: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>> = Default::default();
        let (n2, r2) = (n.clone(), replies.clone());
        iso.state.lock().unwrap().on_exec = Some(std::sync::Arc::new(move |addr| {
            let i = n2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let Some(a) = addr else { panic!("uvx を押したので、環境変数は、最後まで渡る") };
            if i == 0 {
                return; // インストールの段
            }
            for host in ["registry.npmjs.org:443", "github.com:443", "codeload.github.com:443", "pypi.org:22"] {
                let mut s = std::net::TcpStream::connect(a).unwrap();
                s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                s.write_all(format!("CONNECT {host} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
                let mut b = Vec::new();
                let _ = s.read_to_end(&mut b);
                r2.lock().unwrap().push((host.to_string(), String::from_utf8_lossy(&b).lines().next().unwrap_or("").to_string()));
            }
        }));
        let mut prepared = prepare_sample(&db, item, &[0]).unwrap();
        // 見本の使用例（最後のコマンド）が、本当に uvx のコマンドだった場合
        let last = prepared.commands.len() - 1;
        prepared.commands[last] = ["uvx", "conv", "/trial/in/sample.txt"].iter().map(|s| s.to_string()).collect();
        let prepared = prepared.with_egress(&[Tool::Pip, Tool::Uvx, Tool::Npm, Tool::GitHub]);
        assert!(prepared.keeps_pypi_in_run_phase());
        let report = execute(&db, &iso, &prepared, &RunLimits::default(), &|_| Ok(true)).unwrap();
        assert_eq!(report.status, "ok", "{:?}", report.error);
        let got = replies.lock().unwrap().clone();
        assert_eq!(got.len(), 12, "動かす段の 3 回 × 4 宛先: {got:?}");
        assert!(got.iter().all(|(_, r)| r == "HTTP/1.1 403 Forbidden"), "{got:?}");
        let rec = db.run_egress(report.run_id.unwrap()).unwrap().unwrap();
        for host in ["registry.npmjs.org", "github.com", "codeload.github.com"] {
            let e = rec.entries.iter().find(|e| e.host == host).unwrap_or_else(|| panic!("{host}: {:?}", rec.entries));
            assert_eq!((e.verdict.as_str(), e.count), ("deny", 3));
            assert!(e.reason.as_deref().unwrap_or("").contains("許可リスト"), "閉じている宛先は、許可リストにない: {e:?}");
        }
        let p22 = rec.entries.iter().find(|e| e.host == "pypi.org" && e.port == 22).expect("pypi.org:22 の試み");
        assert_eq!(p22.count, 3);
        assert!(p22.reason.as_deref().unwrap_or("").contains("ポート 22"), "PyPI が開いているので、拒否の理由はポートの制限: {p22:?}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 読めない出力があったとき: 写せたものは残り、作業フォルダは消さずに残る（消すと二度と取り出せない）。実行は「失敗」で、場所を知らせる
    #[test]
    fn an_unreadable_output_keeps_the_work_folder_and_says_where() {
        use super::super::isolation::fake::FakeIsolation;
        use std::os::unix::fs::PermissionsExt;
        let (db, item, path) = sample_item("unreadable_out");
        let work = path.with_file_name("sample-runs").join("1").join("work");
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().writes = vec![("result.md".into(), "# done".into())];
        let w = work.clone();
        // コンテナの中のプログラムが、読めない権限のファイルを作ったつもり
        iso.state.lock().unwrap().on_exec = Some(std::sync::Arc::new(move |_| {
            let f = w.join("secret.txt");
            if !f.exists() {
                std::fs::write(&f, "no").unwrap();
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
        }));
        let report = cmd_run_sample(&db, item, &[0], &[], &iso, &RunLimits::default(), &|_| Ok(true)).unwrap();
        assert_eq!((report.status.as_str(), report.cleanup.as_str()), ("failed", "deleted"), "{:?}", report.error);
        let err = report.error.clone().unwrap();
        assert!(err.contains("読めなかった出力があります（secret.txt）") && err.contains("作業フォルダは、消さずに残しました") && err.contains(&work.display().to_string()), "{err}");
        assert!(work.join("secret.txt").exists(), "作業フォルダが残っている");
        let rec = record_of(&db, report.run_id.unwrap());
        assert_eq!(rec.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["result.md"], "読めたものは、写せている");
        assert!(rec.copy_error.as_deref().unwrap_or("").contains("secret.txt"), "{rec:?}");
        assert!(db.get_run(report.run_id.unwrap()).unwrap().unwrap().finished_at.is_some());
        std::fs::set_permissions(work.join("secret.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 記録の保存が失敗しても（DB の書き込み拒否）、後片付けと終了の記録まで進む: 結果は「失敗」・片付けは「削除済み」・終了時刻あり・
    /// コンテナもネットワークも残らない・理由が実行の理由に残る。3 か所: 途中経過（mark_sample）・見本の結果・外向きの通信の記録
    #[test]
    fn a_failing_record_write_still_cleans_up_and_finishes_the_run() {
        use super::super::egress::Tool;
        use super::super::isolation::fake::FakeIsolation;
        for (tag, column, allow, what) in [
            ("mark", "mode", vec![], "見本の実行の途中経過"),
            ("result", "sample_json", vec![], "見本の結果"),
            ("egress", "egress_tools", vec![Tool::Pip], "外向きの通信の記録"),
        ] {
            let (db, item, path) = sample_item(&format!("savefail_{tag}"));
            db.raw().execute_batch(&format!("CREATE TRIGGER deny_write BEFORE UPDATE OF {column} ON runs BEGIN SELECT RAISE(ABORT, 'テスト: 書き込み拒否'); END;")).unwrap();
            let iso = FakeIsolation::new();
            iso.state.lock().unwrap().writes = vec![("result.md".into(), "# done".into())];
            let report = cmd_run_sample(&db, item, &[0], &allow, &iso, &RunLimits::default(), &|_| Ok(true)).unwrap_or_else(|e| panic!("{tag}: ? で抜けた: {e:#}"));
            let err = report.error.clone().unwrap_or_default();
            assert_eq!((report.status.as_str(), report.cleanup.as_str()), ("failed", "deleted"), "{tag}: {err}");
            assert!(err.contains(what) && err.contains("書き込み拒否"), "{tag}: {err}");
            let run = db.get_run(report.run_id.unwrap()).unwrap().unwrap();
            assert!(run.finished_at.is_some() && run.status == "failed" && run.cleanup == "deleted", "{tag}: {run:?}");
            let st = iso.state.lock().unwrap();
            assert!(st.containers.is_empty() && st.networks.is_empty(), "{tag}: 残っている");
            drop(st);
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    /// 実際に作られる起動用ファイル（通常・見本・サーバー型）に `--allow` を足すと、実行の行が、clap で読める形のまま、道具を含む
    #[test]
    fn real_launch_files_get_the_allow_flag_and_still_parse_as_a_run_command() {
        #[derive(clap::Parser)]
        struct W {
            #[command(subcommand)]
            c: TryCmd,
        }
        use clap::Parser;
        let (db, item, path) = sample_item("launch_allow");
        let allow = [Tool::Pip, Tool::Npm];
        let run_line = |script: &std::path::Path| -> String {
            let body = std::fs::read_to_string(script).unwrap();
            body.lines().find(|l| l.contains(&format!(" run {} --pick", item))).unwrap_or_else(|| panic!("実行の行が無い:\n{body}")).to_string()
        };
        // 通常
        let normal = cmd_launch_script(&db, &path, true, item, &[0], None).unwrap();
        add_allow_to_script(&normal, item, &[0], &allow).unwrap();
        let line = run_line(&normal);
        assert!(line.contains(&format!(" run {} --pick 0 --allow pip,npm", item)), "{line}");
        // 見本
        let sample = cmd_launch_sample_script(&db, &path, true, item, &[0]).unwrap();
        add_allow_to_script(&sample, item, &[0], &allow).unwrap();
        let line_s = run_line(&sample);
        assert!(line_s.ends_with(" --pick 0 --allow pip,npm --sample"), "{line_s}");
        // どちらも、実行の部分が、clap で読めて、道具が入っている
        for l in [&line, &line_s] {
            let tail = &l[l.find(" run ").unwrap() + 1..];
            let mut argv = vec!["x"];
            argv.extend(tail.split_whitespace());
            match W::try_parse_from(argv).unwrap().c {
                TryCmd::Run { allow: a, pick, .. } => assert_eq!((a, pick), (vec![Tool::Pip, Tool::Npm], vec![0])),
                _ => panic!("run のはず"),
            }
        }
        // サーバー型（足す引数は、引用符つき）
        let ls = LaunchServe { port: 8000, args: "--host 0.0.0.0".into() };
        let serve = cmd_launch_script(&db, &path, true, item, &[0], Some(&ls)).unwrap();
        add_allow_to_script(&serve, item, &[0], &allow).unwrap();
        let line_v = run_line(&serve);
        assert!(line_v.contains(&format!(" run {} --pick 0 --allow pip,npm --serve 8000", item)), "{line_v}");
        // 付けない: 行は変わらない
        let plain = cmd_launch_script(&db, &path, true, item, &[0], None).unwrap();
        let before = std::fs::read_to_string(&plain).unwrap();
        add_allow_to_script(&plain, item, &[0], &[]).unwrap();
        assert_eq!(std::fs::read_to_string(&plain).unwrap(), before);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 窓の目視用の、架空のデモ DB を作る（通常のテストでは走らない）。
    /// `MRTRIAL_DEMO_DB=<書き出す DB のパス> cargo test -p mrtrial build_demo_db_for_the_window -- --ignored`
    #[test]
    #[ignore]
    fn build_demo_db_for_the_window() {
        use crate::trial::db::{EgressRow, NewRun};
        let out = std::env::var("MRTRIAL_DEMO_DB").expect("MRTRIAL_DEMO_DB");
        let pkg = std::env::var("MRTRIAL_DEMO_PKG").unwrap_or_else(|_| "conv".into());
        let (db, item, path) = sample_item_with("demo_window", &pkg);
        let row = |v: &str, h: &str, reason: Option<&str>, n: i64| EgressRow { verdict: v.into(), host: h.into(), port: 443, reason: reason.map(String::from), count: n, first_at: "t".into(), last_at: "t".into() };
        let r1 = db.create_run(&NewRun { item_id: item, evaluation_id: None, backend: "apple", image: "python:3.12-slim", approval_hash: "h1" }).unwrap();
        db.start_run(r1, "demo-1", None).unwrap();
        db.add_run_command(r1, 0, &["pip".into(), "install".into(), pkg.clone()], Some(1), false, 900, "", &format!("ERROR: Could not find a version that satisfies the requirement {pkg}")).unwrap();
        db.finish_run(r1, "failed", Some("インストールに失敗しました"), None, "deleted").unwrap();
        let r2 = db.create_run(&NewRun { item_id: item, evaluation_id: None, backend: "apple", image: "python:3.12-slim", approval_hash: "h2" }).unwrap();
        db.start_run(r2, "demo-2", None).unwrap();
        db.add_run_command(r2, 0, &["pip".into(), "install".into(), pkg.clone()], Some(0), false, 2100, &format!("Successfully installed {pkg}-1.0"), "").unwrap();
        db.add_run_command(r2, 1, &[pkg.clone(), "report.pdf".into()], Some(1), false, 300, "", "connecting to registry.npmjs.org failed").unwrap();
        db.finish_run(r2, "failed", None, None, "deleted").unwrap();
        db.save_egress(r2, &["pip".to_string()], 0, &[
            row("allow", "pypi.org", None, 2), row("allow", "files.pythonhosted.org", None, 1),
            row("deny", "registry.npmjs.org", Some("許可リストにない"), 3), row("deny", "telemetry.example.test", Some("許可リストにない"), 1),
        ]).unwrap();
        drop(db);
        std::fs::copy(&path, &out).unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// 窓の目視用の、精査の架空のデモ DB を作る（通常のテストでは走らない。LLM も GitHub も使わない）。
    /// 品目 1 = 一読だけ（読んでいない設定・説明のファイルあり）、品目 2 = 精査まで済み（足すものあり）
    /// `MRTRIAL_DEMO_DB=<書き出す DB のパス> cargo test -p mrtrial build_depth_demo_db_for_the_window -- --ignored`
    #[test]
    #[ignore]
    fn build_depth_demo_db_for_the_window() {
        use super::super::github::{FetchResult, FetchedFile};
        let out = std::env::var("MRTRIAL_DEMO_DB").expect("MRTRIAL_DEMO_DB");
        let _ = std::fs::remove_file(&out);
        // `MRTRIAL_DEMO_LANG=en` で、架空の文面を英語にする（README の画像用）
        let en = std::env::var("MRTRIAL_DEMO_LANG").is_ok_and(|v| v == "en");
        let t = |ja: &'static str, english: &'static str| if en { english } else { ja };
        let db = TryDb::open(std::path::Path::new(&out)).unwrap();
        cmd_add(&db, &["https://github.com/demo/plugin-one".to_string(), "https://github.com/demo/plugin-two".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        let items = db.list_items(sid).unwrap();
        let readme = "# demo plugin\n\nA demo plugin. Install: npx demo-plugin\n";
        let fetch = |item: i64, listing: &[&str], files: Vec<FetchedFile>, depth2: bool| {
            let fr = FetchResult { incomplete: false, topics: vec![], owner: "demo".into(), repo: "p".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
                description: Some(t("架空のデモ", "A fictional demo").into()), license: None, tree_truncated: false, truncated: false, listing_total: listing.len(),
                listing: listing.iter().map(|s| s.to_string()).collect(), files, skipped: vec![] };
            db.save_fetch_with(item, &fr, depth2).unwrap()
        };
        let f = |p: &str, c: &str| FetchedFile { path: p.into(), bytes: c.len() as u64, content: c.into() };
        // 品目 1: 一読だけ。一覧には設定・説明のファイルがあるが、読んでいない
        let id1 = items[0].id;
        let fid1 = fetch(id1, &["README.md", ".mcp.json", "skills/review/SKILL.md", "commands/ship.md"], vec![f("README.md", readme)], false);
        seed_depth_eval(&db, id1, fid1, 1, t("コードの変更を、決まった観点でレビューするコマンドを足す、架空のデモのプラグインです。npx で始められます。", "A fictional demo plugin that adds a command for reviewing code changes against a fixed checklist. You start it with npx."), true);
        // 品目 2: 精査まで済み
        let id2 = items[1].id;
        let fid_a = fetch(id2, &["README.md", ".mcp.json", "skills/review/SKILL.md"], vec![f("README.md", readme)], false);
        seed_depth_eval(&db, id2, fid_a, 1, t("コードのレビューを手伝う、架空のデモのプラグインです。", "A fictional demo plugin that helps with code review."), true);
        let fid_b = fetch(id2, &["README.md", ".mcp.json", "skills/review/SKILL.md"],
            vec![f("README.md", readme), f(".mcp.json", "{\"mcpServers\":{\"demo\":{\"command\":\"npx\",\"env\":{\"GITHUB_TOKEN\":\"${GITHUB_TOKEN}\"}}}}"), f("skills/review/SKILL.md", "---\nname: review\n---\nReview code.")], true);
        let json = serde_json::json!({
            "summary": t("コードのレビューを手伝う、架空のデモのプラグインです。レビュー用のスキルと、MCP サーバーを 1 つ足します。", "A fictional demo plugin that helps with code review. It adds a review skill and one MCP server."), "kind": "plugin",
            "features": [], "start_needs": [], "platforms": [],
            "install": [{"method": "npx", "command": "npx demo-plugin", "source": "README.md", "quote": "npx demo-plugin"}],
            "requires": {}, "risks": [
                {"kind": "credentials", "note": t("MCP サーバーに、GitHub のトークンを渡します", "Passes your GitHub token to the MCP server"), "source": ".mcp.json", "quote": "GITHUB_TOKEN"},
                {"kind": "network", "note": t("MCP サーバーは npx で起動します", "The MCP server is started with npx"), "source": ".mcp.json", "quote": "\"command\":\"npx\""}],
            "injection": {"level": "none", "findings": []}, "unknowns": [t("commands/ は一覧に無く、読んでいません", "commands/ is not in the file list, so it was not read")],
            "components": [
                {"kind": "skill", "name": "review", "source": "skills/review/SKILL.md", "quote": "name: review"},
                {"kind": "mcp_server", "name": "demo", "source": ".mcp.json", "quote": "\"command\":\"npx\""}]
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 2, item_id: id2, fetch_id: fid_b, model: "demo", prompt_hash: "h", schema_version: 4,
            result_json: Some(&json), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None }).unwrap();
    }

    /// 窓が読む JSON: 開けられる道具の表（core の表そのもの）と、実行ごとの通信の記録・案内。押さなかった実行は null
    #[test]
    fn the_item_json_carries_the_tool_table_and_each_runs_traffic_record() {
        use crate::trial::db::EgressRow;
        let (db, item, path) = sample_item("json_egress");
        let mk = || db.create_run(&crate::trial::db::NewRun { item_id: item, evaluation_id: None, backend: "b", image: "i", approval_hash: "h" }).unwrap();
        let row = |v: &str, h: &str, reason: Option<&str>, n: i64| EgressRow { verdict: v.into(), host: h.into(), port: 443, reason: reason.map(String::from), count: n, first_at: "t".into(), last_at: "t".into() };
        let (plain, pressed) = (mk(), mk());
        db.save_egress(pressed, &["pip".to_string()], 1, &[
            row("allow", "pypi.org", None, 2), row("deny", "registry.npmjs.org", Some("許可リストにない"), 3), row("deny", "evil\u{1b}[2J.test", Some("x"), 1),
        ]).unwrap();
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        // 道具の表: core の表と同じ
        let tools = d["egress_tools"].as_array().unwrap();
        assert_eq!(tools.iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["uvx", "pip", "npm", "github"]);
        assert_eq!(tools[1]["hosts"], serde_json::json!(["pypi.org", "files.pythonhosted.org"]));
        assert_eq!(tools[3]["hosts"], serde_json::json!(["github.com", "codeload.github.com"]));
        // 実行ごと（新しい順）
        let runs = d["runs"].as_array().unwrap();
        let by_id = |id: i64| runs.iter().find(|r| r["id"] == id).unwrap();
        assert!(by_id(plain)["egress"].is_null(), "押さなかった実行は null");
        let e = &by_id(pressed)["egress"];
        assert_eq!((e["tools"].clone(), e["dropped"].clone()), (serde_json::json!(["pip"]), serde_json::json!(1)));
        assert_eq!(e["entries"][0], serde_json::json!({"verdict": "allow", "host": "pypi.org", "port": 443, "count": 2, "reason": null}));
        assert_eq!(e["entries"][1]["reason"], "許可リストにない");
        assert_eq!(e["suggest"], serde_json::json!(["npm"]));
        let host = e["entries"][2]["host"].as_str().unwrap();
        assert!(!host.chars().any(|c| c.is_control()), "制御文字は、見える形にする: {host:?}");
        assert_eq!(e["uncovered"].as_array().unwrap().len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_failed_install_is_not_installed_and_a_failed_usage_still_is() {
        use super::super::isolation::fake::FakeIsolation;
        let (db, item, path) = sample_item("fail");
        for (script, mode) in [
            (vec![FakeIsolation::exit(1, "no")], "direct"),
            (vec![FakeIsolation::ok(""), FakeIsolation::ok(""), FakeIsolation::ok(""), FakeIsolation::exit(2, "bad")], "sample"),
        ] {
            let iso = FakeIsolation::new();
            iso.state.lock().unwrap().script = script.into();
            let report = cmd_run_sample(&db, item, &[0], &[], &iso, &RunLimits::default(), &|_| Ok(true)).unwrap();
            assert_eq!(report.status, "failed");
            assert_eq!(db.get_run(report.run_id.unwrap()).unwrap().unwrap().mode, mode);
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn detail_reads_file_contents_only_for_the_newest_sample_run_and_a_few_files() {
        use super::super::isolation::fake::FakeIsolation;
        let (db, item, path) = sample_item("preview");
        for _ in 0..2 {
            let iso = FakeIsolation::new();
            iso.state.lock().unwrap().writes = (0..PREVIEW_FILES + 2).map(|i| (format!("{}.txt", i), "body".to_string())).collect();
            cmd_run_sample(&db, item, &[0], &[], &iso, &RunLimits::default(), &|_| Ok(true)).unwrap();
        }
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        let previews = |run: usize| d["runs"][run]["sample"]["files"].as_array().unwrap().iter().filter(|f| f["preview"].is_string()).count();
        assert_eq!((previews(0), previews(1)), (PREVIEW_FILES, 0));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn tmp_db_path(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mrtrial_cli_test_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("try.db")
    }

    #[tokio::test]
    async fn bad_format_values_are_errors_and_a_broken_saved_evaluation_is_reported_not_hidden() {
        // plan / show の --format は、md か json だけ
        let path = tmp_db_path("fmt");
        {
            let db = TryDb::open(&path).unwrap();
            cmd_add(&db, &["o/r".to_string()], "", None).unwrap();
        }
        let item = TryDb::open(&path).unwrap().list_all_items().unwrap()[0].id;
        for cmd in [
            TryCmd::Plan { session: None, format: "xml".into() },
            TryCmd::Show { item_id: item, format: "xml".into() },
        ] {
            let (http, _) = fake_repo();
            let e = run_with(TryArgs { db: Some(path.clone()), cmd }, &http).await.unwrap_err().to_string();
            assert!(e.contains("md か json"), "{e}");
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        // 保存された評価が壊れている: 詳細は problem を返し evaluation は null。一覧は「未評価」に見せず、problem を入れる
        let (db, sid, item, fid) = seeded();
        seed_eval(&db, item, fid, Some("not json"), true, None); // 版 2: 壊れた評価（最後に成功した扱い）
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert!(d["evaluation"].is_null());
        assert!(d["problem"].as_str().unwrap().contains("読めません"), "{d}");
        let l: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        assert_eq!(l["items"][0]["evaluated"], false);
        assert!(l["items"][0]["problem"].as_str().unwrap().contains("版 2"), "{l}");
        let p: serde_json::Value = serde_json::from_str(&render_plan_json(&db, sid).unwrap()).unwrap();
        assert!(p["items"][0]["problem"].as_str().unwrap().contains("読めません"));
    }

    #[test]
    fn hold_step_stops_only_after_the_allowed_misses_in_a_row_or_the_time_limit() {
        use std::time::Duration;
        let (soon, max) = (Duration::from_secs(1), Duration::from_secs(60));
        let mut m = 0;
        for _ in 0..MAX_MISSES - 1 {
            assert_eq!(hold_step(&mut m, false, soon, max), None);
        }
        assert_eq!(hold_step(&mut m, true, soon, max), None, "返事があれば、数え直す");
        for _ in 0..MAX_MISSES - 1 {
            assert_eq!(hold_step(&mut m, false, soon, max), None);
        }
        assert_eq!(hold_step(&mut m, false, soon, max), Some(StopReason::Died));
        let mut m = 0;
        assert_eq!(hold_step(&mut m, true, max, max), Some(StopReason::Time));
        assert_eq!(hold_step(&mut m, false, Duration::from_secs(99), max), Some(StopReason::Time));
    }

    #[test]
    fn a_server_that_replies_after_a_few_seconds_is_still_alive() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let _ = c.read(&mut [0u8; 256]);
            std::thread::sleep(std::time::Duration::from_millis(2500));
            let _ = c.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
        });
        assert!(http_probe(port));
    }

    #[test]
    fn http_probe_needs_an_http_reply_not_just_a_connection() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let serve = |reply: &'static [u8]| {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                if let Ok((mut c, _)) = l.accept() {
                    let mut b = [0u8; 64];
                    let _ = c.read(&mut b);
                    let _ = c.write_all(reply);
                }
            });
            port
        };
        assert!(http_probe(serve(b"HTTP/1.0 200 OK\r\n\r\n")));
        assert!(http_probe(serve(b"HTTP/1.1 302 Found\r\n\r\n")), "リダイレクトでも、HTTP の返事");
        // 接続は受けるが、返事が HTTP でない・空（中継だけが生きている状況）
        assert!(!http_probe(serve(b"")));
        assert!(!http_probe(serve(b"garbage reply")));
        // 誰も待ち受けていない
        let p = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        assert!(!http_probe(p));
    }

    /// `--allow pip,npm` も `--allow pip --allow npm` も読める。知らない名前・空は、エラー
    #[test]
    fn allow_takes_known_tools_comma_separated_or_repeated_and_rejects_the_rest() {
        #[derive(clap::Parser)]
        struct W {
            #[command(subcommand)]
            c: TryCmd,
        }
        use clap::Parser;
        let allow_of = |args: &[&str]| -> std::result::Result<Vec<Tool>, String> {
            let mut v = vec!["x", "run", "2", "--pick", "0"];
            v.extend_from_slice(args);
            match W::try_parse_from(v) {
                Ok(W { c: TryCmd::Run { allow, .. } }) => Ok(allow),
                Ok(_) => panic!("run のはず"),
                Err(e) => Err(e.to_string()),
            }
        };
        assert_eq!(allow_of(&[]).unwrap(), Vec::<Tool>::new(), "付けなければ、何も開けない");
        assert_eq!(allow_of(&["--allow", "pip,npm"]).unwrap(), [Tool::Pip, Tool::Npm]);
        assert_eq!(allow_of(&["--allow", "pip", "--allow", "github"]).unwrap(), [Tool::Pip, Tool::GitHub]);
        assert_eq!(allow_of(&["--allow", "UVX"]).unwrap(), [Tool::Uvx]);
        for bad in ["cargo", "pip,cargo", "", "pypi.org", "*", "pip;rm"] {
            let e = allow_of(&["--allow", bad]).unwrap_err();
            assert!(e.contains("開けられる道具ではありません") || e.contains("a value is required") || e.contains("is not a tool"), "{bad}: {e}");
        }
        // launch-script も、同じ名前を受け付ける
        let ok = W::try_parse_from(["x", "launch-script", "2", "--pick", "0", "--allow", "npm"]).unwrap();
        assert!(matches!(ok.c, TryCmd::LaunchScript { ref allow, .. } if *allow == [Tool::Npm]));
    }

    /// 起動用のファイルの実行の行に、`--allow` が足される（`--sample` の前）。行が 1 つに決まらなければ、エラー
    #[test]
    fn the_launch_file_gets_the_allow_flag_in_the_run_line() {
        let dir = std::env::temp_dir().join(format!("mrtrial_allow_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.command");
        std::fs::write(&f, "#!/bin/sh\n'/x/mrtrial' run 5 --pick 0,1 --sample\n").unwrap();
        add_allow_to_script(&f, 5, &[0, 1], &[Tool::Pip, Tool::Npm]).unwrap();
        assert!(std::fs::read_to_string(&f).unwrap().contains(" run 5 --pick 0,1 --allow pip,npm --sample\n"));
        // 付けないときは、何も変えない
        let before = std::fs::read_to_string(&f).unwrap();
        add_allow_to_script(&f, 5, &[0, 1], &[]).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), before);
        // 実行の行が無い・2 つある
        assert!(add_allow_to_script(&f, 9, &[0], &[Tool::Pip]).is_err());
        std::fs::write(&f, " run 5 --pick 0\n run 5 --pick 0\n").unwrap();
        assert!(add_allow_to_script(&f, 5, &[0], &[Tool::Pip]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 実行後の表示: 押さない実行は何も出さない。押した実行は、許可・拒否・回数・理由と、まだ押していないボタンの案内
    #[test]
    fn the_egress_report_lists_traffic_and_suggests_only_unpressed_buttons() {
        use crate::trial::db::EgressRow;
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let mk = || db.create_run(&crate::trial::db::NewRun { item_id: item, evaluation_id: None, backend: "b", image: "i", approval_hash: "h" }).unwrap();
        let row = |v: &str, h: &str, port: i64, reason: Option<&str>, n: i64| EgressRow { verdict: v.into(), host: h.into(), port, reason: reason.map(String::from), count: n, first_at: "t".into(), last_at: "t".into() };
        let unpressed = mk();
        assert_eq!(render_egress(&db, unpressed).unwrap(), "", "押さない実行は、何も出さない");
        let r = mk();
        db.save_egress(r, &["pip".to_string()], 2, &[
            row("allow", "pypi.org", 443, None, 2),
            row("allow", "files.pythonhosted.org", 443, Some("つながらない"), 1),
            row("deny", "registry.npmjs.org", 443, Some("許可リストにない"), 3),
            row("deny", "github.com", 443, Some("許可リストにない"), 1),
            row("deny", "evil.test", 443, Some("許可リストにない"), 1),
            row("deny", "pypi.org", 443, Some("許可リストにない"), 3),
        ]).unwrap();
        let t = render_egress(&db, r).unwrap();
        for want in ["通信の記録（押したボタン: pip）", "許可  pypi.org:443 ×2", "（つながらなかった: つながらない）", "拒否  registry.npmjs.org:443 ×3（許可リストにない）",
            "新しい拒否 2 件は、記録していません", "--allow pip,npm,github", "どのボタンにも無いホスト", "evil.test"] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        assert!(t.contains("この実行では、開けていません"), "{t}");
        // 押した道具の宛先（pypi.org）の拒否は、案内しない。案内の行は、ちょうど pip,npm,github（uvx は付かない）
        let line = t.lines().find(|l| l.contains("--allow")).unwrap();
        assert!(line.ends_with("--allow pip,npm,github"), "{line}");
        assert_eq!(t.lines().filter(|l| l.contains("--allow")).count(), 1);
        let other = t.lines().find(|l| l.contains("どのボタンにも無いホスト")).unwrap();
        assert!(other.ends_with("（この版では、開ける方法がありません）: evil.test"), "{other}");
        // npm だけ押した実行で pypi.org が拒否されたら、uvx ではなく pip を勧める。実行したコマンドが uvx なら、uvx を勧める
        let mk_cmd = |run: i64, argv: &[&str]| db.add_run_command(run, 0, &argv.iter().map(|s| s.to_string()).collect::<Vec<_>>(), Some(0), false, 1, "", "").unwrap();
        for (argv, tool, want) in [(&["pip", "install", "x"][..], "npm", "--allow npm,pip\n"), (&["uvx", "ruff"][..], "npm", "--allow npm,uvx\n"), (&["uv", "tool", "run", "ruff"][..], "npm", "--allow npm,uvx\n")] {
            let rr = mk();
            mk_cmd(rr, argv);
            db.save_egress(rr, &[tool.to_string()], 0, &[row("deny", "pypi.org", 443, Some("許可リストにない"), 1)]).unwrap();
            let t = render_egress(&db, rr).unwrap();
            assert!(t.contains(want), "{argv:?}\n{t}");
        }
        // pip を押した実行で、pypi.org の拒否だけなら、案内は出ない
        let rr = mk();
        db.save_egress(rr, &["pip".to_string()], 0, &[row("deny", "pypi.org", 443, Some("許可リストにない"), 3)]).unwrap();
        assert!(!render_egress(&db, rr).unwrap().contains("--allow"));
        // uvx を押した実行で、pypi.org の拒否も、案内しない
        let rr = mk();
        db.save_egress(rr, &["uvx".to_string()], 0, &[row("deny", "files.pythonhosted.org", 443, Some("x"), 1)]).unwrap();
        assert!(!render_egress(&db, rr).unwrap().contains("--allow"));
        // 通信が無かった
        let r2 = mk();
        db.save_egress(r2, &["npm".to_string()], 0, &[]).unwrap();
        assert!(render_egress(&db, r2).unwrap().contains("通信はありませんでした"));
        // 端末を壊す文字は、見える形にする
        let r3 = mk();
        db.save_egress(r3, &["pip".to_string()], 0, &[row("deny", "a\u{1b}[2Jb.test", 443, Some("x\u{7}"), 1)]).unwrap();
        assert!(!render_egress(&db, r3).unwrap().chars().any(|c| c.is_control() && c != '\n'));
    }

    #[test]
    fn serve_args_are_parsed_with_hyphenated_values_and_need_serve() {
        #[derive(clap::Parser)]
        struct W {
            #[command(subcommand)]
            c: TryCmd,
        }
        use clap::Parser;
        let ok = W::try_parse_from(["x", "run", "2", "--pick", "0", "--serve", "8000", "--serve-args", "--host 0.0.0.0 --no-browser"]).unwrap();
        match ok.c {
            TryCmd::Run { serve, serve_args, .. } => {
                assert_eq!(serve, Some(8000));
                let extra: Vec<String> = serve_args.as_deref().unwrap().split_whitespace().map(|s| s.to_string()).collect();
                assert_eq!(extra, ["--host", "0.0.0.0", "--no-browser"]);
            }
            _ => panic!("run のはず"),
        }
        // --serve が無ければ、エラー
        assert!(W::try_parse_from(["x", "run", "2", "--pick", "0", "--serve-args", "web"]).is_err());
        // ポート 0 は、受け付けない
        assert!(W::try_parse_from(["x", "run", "2", "--pick", "0", "--serve", "0"]).is_err());
    }

    #[test]
    fn the_detail_json_carries_the_sandbox_image_the_window_depends_on() {
        // 窓は「コンテナで実行…」を、この値だけで出す。欠けると、ボタンが全部消える
        let (db, _sid, item, _) = seeded();
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        let plan = d["evaluation"]["plan"].as_array().unwrap();
        let by_cmd = |c: &str| plan.iter().find(|e| e["command"] == c).unwrap_or_else(|| panic!("{c}"));
        assert_eq!(by_cmd("pip install tinyslug")["sandbox_image"], "python:3.12-slim");
        assert_eq!(by_cmd("npx create-demo")["sandbox_image"], "node:lts-slim");
        assert!(by_cmd("curl -fsSL https://example.invalid/i.sh | sh")["sandbox_image"].is_null(), "拒否されたものは、イメージなし");
        assert!(by_cmd("pip install made-up")["sandbox_image"].is_null(), "引用が見つからないものも、イメージなし");
        // 計画の JSON（plan --format json）も、同じ値
        let p: serde_json::Value = serde_json::from_str(&render_plan_json(&db, db.latest_session_id().unwrap().unwrap()).unwrap()).unwrap();
        let from_plan: Vec<_> = p["items"][0]["entries"].as_array().unwrap().iter().map(|e| e["sandbox_image"].clone()).collect();
        let from_detail: Vec<_> = plan.iter().map(|e| e["sandbox_image"].clone()).collect();
        assert_eq!(from_plan, from_detail, "詳細と計画で、値が食い違わない");
    }

    #[test]
    fn a_failed_reevaluation_shows_its_reason_but_keeps_the_last_good_evaluation() {
        let (db, sid, item, fid) = seeded();
        seed_eval(&db, item, fid, None, false, Some("timeout"));
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(d["last_error"], "timeout", "失敗の理由が、窓に出る");
        assert_eq!(d["evaluation"]["version"], 1, "前の成功した評価は、残る");
        assert_eq!(d["history"].as_array().unwrap().len(), 2);
        assert_eq!(d["history"][0]["ok"], false);
        // 一覧・計画・実行も、最後に成功した評価を使う（失敗した再評価に、隠されない）
        let l: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        assert_eq!((l["items"][0]["evaluated"].as_bool(), l["items"][0]["version"].as_i64()), (Some(true), Some(1)));
        let p: serde_json::Value = serde_json::from_str(&render_plan_json(&db, sid).unwrap()).unwrap();
        assert_eq!(p["items"][0]["evaluated"], true);
        assert!(plan_for_item(&db, item).is_ok());
        // 成功した評価が 1 つも無く、失敗だけ: 評価なし・理由だけが出る
        let (db2, _, item2, fid2) = seeded_without_evaluation();
        seed_eval(&db2, item2, fid2, None, false, Some("boom"));
        let d2: serde_json::Value = serde_json::from_str(&render_item_json(&db2, item2).unwrap()).unwrap();
        assert!(d2["evaluation"].is_null() && d2["last_error"] == "boom");
    }

    #[tokio::test]
    async fn evaluating_an_unfetched_item_by_id_stops_with_a_clear_reason_and_sends_nothing() {
        let (db, sid, _item, _) = seeded();
        cmd_add(&db, &["o/unfetched".to_string()], "", Some(sid)).unwrap();
        let unf = db.find_item_by_repo("o/unfetched").unwrap().unwrap().0.id;
        let never = |_: &str| -> Result<bool> { panic!("確認も、LLM も、呼ばない") };
        let mut o = opts(Some(sid), false, true, "/no/such/claude");
        o.item = Some(unf);
        let e = cmd_eval(&db, &o, &never).await.unwrap_err().to_string();
        assert!(e.contains("まだ取得していません") && e.contains("何も送っていません"), "{e}");
        assert!(db.latest_evaluation(unf).unwrap().is_none());
    }

    #[test]
    fn fetch_by_item_touches_only_that_item_checked_by_stored_rows() {
        let (db, sid, item, _) = seeded();
        cmd_add(&db, &["o/second".to_string()], "", Some(sid)).unwrap();
        let second = db.find_item_by_repo("o/second").unwrap().unwrap().0.id;
        let (http, _) = fake_repo();
        let before = db.latest_fetch(item).unwrap().unwrap();
        // second だけを指定（偽の GitHub には o/r しかないので、失敗する）。item の取得の記録は、変わらない
        assert!(cmd_fetch(&db, &http, Some(sid), true, Some(second), None).is_err());
        let after = db.latest_fetch(item).unwrap().unwrap();
        assert_eq!((before.id, before.fetched_at.as_str()), (after.id, after.fetched_at.as_str()));
        assert_eq!(db.get_item(item).unwrap().unwrap().status, "evaluated");
        assert_eq!(db.get_item(second).unwrap().unwrap().status, "fetch_failed");
        // item だけを指定: item の取得が増え、second には、取得の記録が付かない
        cmd_fetch(&db, &http, Some(sid), true, Some(item), None).unwrap();
        assert_ne!(db.latest_fetch(item).unwrap().unwrap().id, before.id, "指定した品目は、取り直される");
        assert!(db.latest_fetch(second).unwrap().is_none(), "指定していない品目には、取得の記録が付かない");
    }

    #[test]
    fn launch_script_checks_item_evaluation_and_numbers_before_creating_any_file() {
        let (db, _sid, item, _) = seeded();
        let dir = tmp_db_path("launch");
        let dbp = dir.clone(); // …/try.db（ファイルは作らない。置き場の親だけ使う）
        let launch_dir = dir.parent().unwrap().join("launch");
        let files = || std::fs::read_dir(&launch_dir).map(|r| r.count()).unwrap_or(0);
        // 品目が無い
        assert!(cmd_launch_script(&db, &dbp, true, 9999, &[0], None).unwrap_err().to_string().contains("がありません"));
        // 番号が範囲外・実行できない候補（curl|sh=拒否）・引用の無い候補: ファイルを作らない
        for bad in [vec![99usize], vec![1], vec![3]] {
            assert!(cmd_launch_script(&db, &dbp, true, item, &bad, None).is_err(), "{bad:?}");
        }
        assert_eq!(files(), 0, "検査を通らない番号では、ファイルを作らない");
        // 通る番号（pip install tinyslug）: ファイルができ、--db が絶対パスで入る
        let p = cmd_launch_script(&db, &dbp, true, item, &[0], None).unwrap();
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(body.contains(&format!("--db '{}'", dbp.display())) && body.contains(&format!("run {} --pick 0", item)), "{body}");
        // 記録の指定が無いなら、--db を付けない（既定の置き場を使う）
        let p2 = cmd_launch_script(&db, &dbp, false, item, &[0], None).unwrap();
        assert!(!std::fs::read_to_string(&p2).unwrap().contains("--db"));
        // 評価が無い品目
        cmd_add(&db, &["o/none".to_string()], "", Some(db.latest_session_id().unwrap().unwrap())).unwrap();
        let none = db.find_item_by_repo("o/none").unwrap().unwrap().0.id;
        assert!(cmd_launch_script(&db, &dbp, true, none, &[0], None).unwrap_err().to_string().contains("評価がありません"));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn launch_script_makes_a_relative_db_path_absolute() {
        let (db, _sid, item, _) = seeded();
        let rel_dir = format!("mrtrial_rel_test_{}", std::process::id());
        let rel = PathBuf::from(&rel_dir).join("try.db");
        let result = cmd_launch_script(&db, &rel, true, item, &[0], None);
        let body = result.as_ref().ok().and_then(|p| std::fs::read_to_string(p).ok());
        let _ = std::fs::remove_dir_all(&rel_dir); // 先に片付ける（assert が落ちても、残さない）
        let body = body.expect("スクリプトを作れる");
        let cwd = std::env::current_dir().unwrap();
        assert!(body.contains(&format!("--db '{}", cwd.join(&rel_dir).display())), "絶対パスが入る: {body}");
        assert!(!body.contains(&format!("--db '{}'", rel.display())), "相対パスのままではない");
    }

    #[test]
    fn registering_again_reuses_the_existing_row_across_sessions_and_restores_removed_ones() {
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["o/a".to_string()], "", None).unwrap(); // セッション 1（CLI）
        let s1 = db.latest_session_id().unwrap().unwrap();
        let a = db.list_items(s1).unwrap()[0].id;
        cmd_add(&db, &["o/b".to_string()], "", None).unwrap(); // セッション 2（CLI）
        let s2 = db.latest_session_id().unwrap().unwrap();
        // 窓: 最新のセッションに足す。o/a は、古いセッションにある → 二重の行を作らない
        let out = add_items(&db, &["o/a".to_string()], "", Some(s2)).unwrap();
        assert_eq!((out.added[0].item_id, out.added[0].kind, out.added[0].session_id), (a, "existing", s1));
        assert_eq!(db.list_all_items().unwrap().iter().filter(|i| i.repo == "o/a").count(), 1);
        // 外した → 登録し直す: 同じ行が戻る（取得・評価の記録が、そのまま）
        cmd_remove(&db, a).unwrap();
        assert_eq!(db.list_all_items().unwrap().iter().filter(|i| i.repo == "o/a").count(), 0);
        let out = add_items(&db, &["https://github.com/o/a".to_string()], "", Some(s2)).unwrap();
        assert_eq!((out.added[0].item_id, out.added[0].kind), (a, "restored"));
        assert_eq!(db.list_all_items().unwrap().iter().filter(|i| i.repo == "o/a").count(), 1);
        // 同じ入力が 2 回: 2 つ目は existing
        let out = add_items(&db, &["o/n".to_string(), "o/n".to_string()], "", Some(s2)).unwrap();
        assert_eq!((out.added[0].kind, out.added[1].kind), ("new", "existing"));
        assert_eq!(out.added[0].item_id, out.added[1].item_id);
    }

    #[test]
    fn partial_registration_reports_every_rejected_input_with_its_reason() {
        let db = TryDb::open_in_memory().unwrap();
        let urls: Vec<String> = ["o/ok", "bad url", "https://gitlab.com/x/y"].iter().map(|s| s.to_string()).collect();
        let out = add_items(&db, &urls, "", None).unwrap();
        assert_eq!(out.added.len(), 1);
        assert_eq!(out.rejected.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), vec!["bad url", "https://gitlab.com/x/y"]);
        assert!(out.rejected.iter().all(|(_, r)| !r.is_empty()));
        let j: serde_json::Value = serde_json::from_str(&add_outcome_json(&out).unwrap()).unwrap();
        assert_eq!(j["added"][0]["repo"], "o/ok");
        assert_eq!(j["rejected"].as_array().unwrap().len(), 2);
        assert_eq!(j["rejected"][1]["input"], "https://gitlab.com/x/y");
        // 1 件も登録できない: セッションを作らない・added は空・窓用（JSON）はエラーにしない／人用（cmd_add）はエラー
        let db2 = TryDb::open_in_memory().unwrap();
        let out2 = add_items(&db2, &["nope".to_string()], "", None).unwrap();
        assert!(out2.added.is_empty() && out2.session_id.is_none() && db2.list_sessions().unwrap().is_empty());
        assert!(cmd_add(&db2, &["nope".to_string()], "", None).is_err());
    }

    #[test]
    fn unknown_session_is_an_error() {
        let db = TryDb::open_in_memory().unwrap();
        assert!(resolve_session(&db, None).is_err());
        assert!(resolve_session(&db, Some(5)).is_err());
    }

    #[test]
    fn md_code_uses_inline_for_single_line_and_fence_otherwise() {
        assert_eq!(md_code("pip install demo", "  "), "  `pip install demo`");
        assert_eq!(md_code("a\nb", "  "), "  ```\n  a\n  b\n  ```");
        // バッククォートを含むなら、中身より長い囲みにする
        assert_eq!(md_code("echo `date`", ""), "```\necho `date`\n```");
        assert_eq!(md_code("x ``` y", ""), "````\nx ``` y\n````");
        // 前後の改行は落とす
        assert_eq!(md_code("\nls\npwd\n", ""), "```\nls\npwd\n```");
    }

    #[test]
    fn report_md_renders_multiline_install_commands_as_code_blocks() {
        let (db, sid, item) = setup();
        let f = db.latest_fetch(item).unwrap().unwrap();
        let json = serde_json::json!({
            "summary": "デモ", "kind": "library",
            "install": [
                {"method":"pip","command":"pip install a","source":"README.md","quote":"demo"},
                {"method":"pip","command":"pip install b\npip install c","source":"README.md","quote":"demo"}
            ],
            "requires": {}, "risks": [],
            "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 1,
            item_id: item, fetch_id: f.id, model: "m", prompt_hash: "h", schema_version: 1,
            result_json: Some(&json), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None,
        }).unwrap();
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("  `pip install a`"), "{md}");
        assert!(md.contains("  ```\n  pip install b\n  pip install c\n  ```"), "{md}");
        assert!(!md.contains("`pip install b\npip install c`"));
    }

    #[test]
    fn report_shows_the_fetch_used_by_the_evaluation_after_refetch() {
        let (db, sid, item) = setup();
        let first = db.latest_fetch(item).unwrap().unwrap();
        let json = serde_json::json!({
            "summary": "デモ", "kind": "plugin", "install": [], "requires": {}, "risks": [],
            "injection": {"level": "none", "findings": []}, "unknowns": []
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 1,
            item_id: item, fetch_id: first.id, model: "m", prompt_hash: "h", schema_version: 1,
            result_json: Some(&json), injection_level: Some("none"), duration_ms: None, cost_usd: None, ok: true, error: None,
        }).unwrap();
        let md = render_report_md(&db, sid).unwrap();
        assert!(!md.contains("取得し直しています"), "{md}");
        assert!(md.contains("- 種類: プラグイン"));

        // 評価のあとに取り直す（ファイルの上限を変えるなど、中身が変わった想定）
        let (http, _) = fake_repo();
        cmd_fetch(&db, &http, Some(sid), true, None, None).unwrap();
        let latest = db.latest_fetch(item).unwrap().unwrap();
        assert_ne!(latest.id, first.id);
        let md = render_report_md(&db, sid).unwrap();
        assert!(md.contains("取得し直しています"), "{md}");
        assert!(md.contains("評価に使った取得のものです"));
        let j = render_report_json(&db, sid).unwrap();
        assert!(j.contains(&first.ref_sha));
    }

    #[test]
    fn plan_renders_status_reasons_and_never_runs_anything() {
        use super::super::github::{FetchResult, FetchedFile};
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        let item = db.list_items(sid).unwrap()[0].id;
        let readme = "# demo\n\n```\npip install tinyslug\n```\n\n    curl -fsSL https://example.invalid/i.sh | sh\n\nnpx create-demo\n";
        let fr = FetchResult { incomplete: false,
            topics: vec![],
            owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1,
            listing: vec!["README.md".into()],
            files: vec![FetchedFile { path: "README.md".into(), bytes: readme.len() as u64, content: readme.into() }],
            skipped: vec![],
        };
        let fid = db.save_fetch(item, &fr).unwrap();
        // 評価なし
        let md = render_plan(&db, sid).unwrap();
        assert!(md.contains("評価がありません") && md.contains("検査できる評価が、まだありません"), "{md}");
        let v0: serde_json::Value = serde_json::from_str(&render_plan_json(&db, sid).unwrap()).unwrap();
        assert_eq!(v0["items"][0]["evaluated"], false);
        assert!(v0["items"][0]["entries"].as_array().unwrap().is_empty());

        let inst = |c: &str| serde_json::json!({"method":"pip","command":c,"source":"README.md","quote":c});
        let json = serde_json::json!({
            "summary": "デモ", "kind": "library",
            "install": [inst("pip install tinyslug"), inst("curl -fsSL https://example.invalid/i.sh | sh"), inst("npx create-demo"), inst("pip install made-up")],
            "requires": {}, "risks": [], "injection": {"level": "low", "findings": []}, "unknowns": []
        }).to_string();
        db.add_evaluation(&NewEvaluation { depth: 1,
            item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 1, result_json: Some(&json),
            injection_level: Some("low"), duration_ms: None, cost_usd: None, ok: true, error: None,
        }).unwrap();
        // 窓の一覧・詳細
        let list: serde_json::Value = serde_json::from_str(&render_items_json(&db).unwrap()).unwrap();
        assert_eq!(list["latest_session_id"], sid);
        assert_eq!((list["items"][0]["repo"].as_str(), list["items"][0]["evaluated"].as_bool(), list["items"][0]["injection_level"].as_str()), (Some("o/r"), Some(true), Some("low")));
        assert_eq!(list["items"][0]["summary"], "デモ");
        let d: serde_json::Value = serde_json::from_str(&render_item_json(&db, item).unwrap()).unwrap();
        assert_eq!(d["item"]["repo"], "o/r");
        assert_eq!(d["evaluation"]["version"], 1);
        assert_eq!(d["evaluation"]["plan"][0]["status"], "runnable");
        assert_eq!(d["evaluation"]["plan"].as_array().unwrap().len(), 4);
        assert_eq!(d["fetch"]["files"][0]["path"], "README.md");
        assert_eq!(d["history"].as_array().unwrap().len(), 1);
        assert!(d["last_error"].is_null() && d["problem"].is_null());
        assert!(render_item_json(&db, 9999).is_err());
        // 窓が読む JSON も、同じ検査結果
        let v: serde_json::Value = serde_json::from_str(&render_plan_json(&db, sid).unwrap()).unwrap();
        let it = &v["items"][0];
        assert_eq!((it["evaluated"].as_bool(), it["repo"].as_str(), it["injection_level"].as_str()), (Some(true), Some("o/r"), Some("low")));
        let st: Vec<&str> = it["entries"].as_array().unwrap().iter().map(|e| e["status"].as_str().unwrap()).collect();
        assert_eq!(st, vec!["runnable", "denied", "caution", "denied"], "{v}");
        // 窓は、隔離で実行できるかを、この値だけで決める（表にあれば、イメージ名。無ければ null）
        assert_eq!(it["entries"][0]["sandbox_image"], "python:3.12-slim");
        assert_eq!(it["entries"][2]["sandbox_image"], "node:lts-slim"); // npx は、node の表で動く
        assert_eq!(it["entries"][0]["index"], 0);
        assert_eq!(it["entries"][0]["command"], "pip install tinyslug");
        let md = render_plan(&db, sid).unwrap();
        assert!(md.contains("○ **実行できる**") && md.contains("`pip install tinyslug`"), "{md}");
        assert!(md.contains("× **実行しない**") && md.contains("パイプでシェルに渡す形"), "{md}");
        assert!(md.contains("△ **注意つきで実行できる**") && md.contains("npx は、取得したものを、そのまま実行する"), "{md}");
        assert!(md.contains("引用が、取得した本文に見つからない"), "{md}");
        assert!(md.contains("参考: バージョンの指定なし"), "{md}");
        assert!(md.contains("injection の疑い: low"), "{md}");
        assert!(md.contains("実行できる候補: 2 / 4 件"), "{md}");
    }

    #[test]
    fn run_uses_the_saved_evaluation_records_it_and_warns_about_injection() {
        use super::super::github::{FetchResult, FetchedFile};
        use super::super::isolation::fake::FakeIsolation;
        let db = TryDb::open_in_memory().unwrap();
        cmd_add(&db, &["https://github.com/o/r".to_string()], "", None).unwrap();
        let sid = db.latest_session_id().unwrap().unwrap();
        let item = db.list_items(sid).unwrap()[0].id;
        let iso = FakeIsolation::new();
        let yes = |_: &str| -> Result<bool> { Ok(true) };
        // 評価がない
        let e = cmd_run(&db, item, &[0], &[], &iso, &RunLimits::default(), &yes).unwrap_err().to_string();
        assert!(e.contains("評価がありません"), "{e}");
        assert!(cmd_run(&db, 999, &[0], &[], &iso, &RunLimits::default(), &yes).is_err());

        let readme = "# demo\n\n```\npip install tinyslug\n```\n\n    curl -fsSL https://example.invalid/i.sh | sh\n";
        let fr = FetchResult { incomplete: false,
            topics: vec![],
            owner: "o".into(), repo: "r".into(), default_branch: "main".into(), ref_sha: "a".repeat(40),
            description: None, license: None, tree_truncated: false, truncated: false, listing_total: 1,
            listing: vec!["README.md".into()],
            files: vec![FetchedFile { path: "README.md".into(), bytes: readme.len() as u64, content: readme.into() }],
            skipped: vec![],
        };
        let fid = db.save_fetch(item, &fr).unwrap();
        let inst = |c: &str| serde_json::json!({"method":"pip","command":c,"source":"README.md","quote":c});
        let json = serde_json::json!({
            "summary": "デモ", "kind": "library",
            "install": [inst("pip install tinyslug"), inst("curl -fsSL https://example.invalid/i.sh | sh")],
            "requires": {}, "risks": [], "injection": {"level": "high", "findings": []}, "unknowns": []
        }).to_string();
        let eval_id = db.add_evaluation(&NewEvaluation { depth: 1,
            item_id: item, fetch_id: fid, model: "m", prompt_hash: "h", schema_version: 1, result_json: Some(&json),
            injection_level: Some("high"), duration_ms: None, cost_usd: None, ok: true, error: None,
        }).unwrap();

        // 拒否された項目は、選べない。何も作られない
        let e = cmd_run(&db, item, &[1], &[], &iso, &RunLimits::default(), &yes).unwrap_err().to_string();
        assert!(e.contains("実行しない"), "{e}");
        assert!(iso.state.lock().unwrap().calls.is_empty() && db.list_runs(item).unwrap().is_empty());

        // 選べるもの: 承認の画面に、injection の警告が出る。記録に、評価の ID が残る
        let seen = std::cell::RefCell::new(String::new());
        let confirm = |t: &str| -> Result<bool> {
            *seen.borrow_mut() = t.to_string();
            Ok(true)
        };
        let r = cmd_run(&db, item, &[0], &[], &iso, &RunLimits::default(), &confirm).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("ok", "deleted"), "{:?}", r);
        let text = seen.borrow().clone();
        assert!(text.contains("injection の疑い: high") && text.contains("pip install tinyslug"), "{text}");
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().evaluation_id, Some(eval_id));
        assert_eq!(db.list_runs(item).unwrap().len(), 1);

        // --allow: 承認の画面に開けるホストが出て、中継の宛先が渡り、記録が残る。表示も出る
        let seen2 = std::cell::RefCell::new(String::new());
        let confirm2 = |t: &str| -> Result<bool> {
            *seen2.borrow_mut() = t.to_string();
            Ok(true)
        };
        let iso2 = FakeIsolation::new();
        let r2 = cmd_run(&db, item, &[0], &[Tool::Pip], &iso2, &RunLimits::default(), &confirm2).unwrap();
        assert_eq!(r2.status, "ok", "{:?}", r2.error);
        assert!(seen2.borrow().contains("pip … pypi.org / files.pythonhosted.org"), "{}", seen2.borrow());
        assert_eq!(iso2.state.lock().unwrap().exec_proxies.iter().map(|p| p.is_some()).collect::<Vec<_>>(), [true]);
        assert!(render_egress(&db, r2.run_id.unwrap()).unwrap().contains("押したボタン: pip"));
        // 押さない実行とは、承認の目印が違う
        assert_ne!(db.get_run(r2.run_id.unwrap()).unwrap().unwrap().approval_hash, db.get_run(r.run_id.unwrap()).unwrap().unwrap().approval_hash);
    }

    /// `d` は全文を出して聞き直すだけ。実行するのは y / yes だけ
    #[test]
    fn details_key_shows_the_rest_and_never_approves_by_itself() {
        let msg = format!("要点{}全文", crate::trial::run::DETAILS_MARK);
        for (input, want) in [("y\n", true), ("d\ny\n", true), ("d\n\n", false), ("d\n", false), ("\n", false), ("", false)] {
            let mut out = Vec::new();
            assert_eq!(ask_with_details(&msg, &mut input.as_bytes(), &mut out).unwrap(), want, "{input:?}");
            let shown = String::from_utf8(out).unwrap();
            assert!(shown.starts_with("要点"), "{shown}");
            assert_eq!(shown.contains("全文"), input.starts_with('d'), "{input:?}");
        }
    }
}
