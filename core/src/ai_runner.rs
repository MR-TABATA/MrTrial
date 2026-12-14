use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

/// 子プロセスの標準入力の扱い。
#[derive(Debug, Clone)]
pub enum StdinMode {
    /// 親から引き継ぐ（従来の `execute_ai` の動き）
    Inherit,
    /// 何も渡さない（すぐ閉じる）
    Null,
    /// この文字列を渡して閉じる
    Text(String),
}

/// 子プロセスの環境変数の扱い。
#[derive(Debug, Clone)]
pub enum EnvMode {
    /// 親の環境を全部引き継ぐ（PATH だけ補う。従来の `execute_ai` の動き）
    Inherit,
    /// 親の環境を捨てて、許可した名前だけを渡す。
    /// `keep` は、親から写す名前（`DEFAULT_KEEP_ENV` に足す）。`set` は、値を直接指定する（`keep` より優先）。
    Minimal { keep: Vec<String>, set: Vec<(String, String)> },
}

/// `EnvMode::Minimal` で、常に親から写す名前。秘密になりうるもの（トークン・API キーなど）は含めない。
pub const DEFAULT_KEEP_ENV: [&str; 5] = ["HOME", "USER", "LANG", "LC_ALL", "TMPDIR"];

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub stdin: StdinMode,
    pub cwd: Option<PathBuf>,
    pub env: EnvMode,
    /// 全体の制限時間。超えたら子プロセスを止めてエラーにする。
    pub timeout: Option<Duration>,
    /// 子を専用のプロセスグループで走らせる。制限時間・Ctrl-C のとき、子が起こした孫プロセスも、グループごと止める。
    /// 端末の Ctrl-C は子に届かなくなるので、実行器が受けて、グループごと止める。
    pub own_process_group: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions { stdin: StdinMode::Inherit, cwd: None, env: EnvMode::Inherit, timeout: None, own_process_group: false }
    }
}

/// 出力の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
    /// 読み取りエラーなど、実行器自身からの知らせ
    Notice,
}

/// PATH に ~/.local/bin, /opt/homebrew/bin 等を確実に含める（親の PATH を後ろに残す）
pub fn augmented_path(current_path: &str, home: &str) -> String {
    let local_bin = format!("{}/.local/bin", home);
    format!("{}:/opt/homebrew/bin:/usr/local/bin:{}", local_bin, current_path)
}

fn fixed_path(home: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !home.is_empty() {
        parts.push(format!("{}/.local/bin", home));
    }
    parts.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(String::from));
    parts.join(":")
}

/// `EnvMode::Minimal` で子プロセスに渡す環境を作る（親の環境は `parent` で引く）。
/// PATH は固定（親の PATH は引き継がない）。`set` で PATH を指定したときは、それを使う。
pub fn minimal_env(
    parent: &dyn Fn(&str) -> Option<String>,
    keep: &[String],
    set: &[(String, String)],
) -> Vec<(String, String)> {
    let mut m: BTreeMap<String, String> = BTreeMap::new();
    for k in DEFAULT_KEEP_ENV.iter().copied().chain(keep.iter().map(String::as_str)) {
        if k.is_empty() || k.contains('=') {
            continue;
        }
        if let Some(v) = parent(k) {
            m.insert(k.to_string(), v);
        }
    }
    for (k, v) in set {
        m.insert(k.clone(), v.clone());
    }
    if !m.contains_key("PATH") {
        let home = m.get("HOME").cloned().unwrap_or_default();
        m.insert("PATH".to_string(), fixed_path(&home));
    }
    m.into_iter().collect()
}

fn apply_env(cmd: &mut Command, mode: &EnvMode) {
    match mode {
        EnvMode::Inherit => {
            let current_path = std::env::var("PATH").unwrap_or_default();
            let home = std::env::var("HOME").unwrap_or_default();
            cmd.env("PATH", augmented_path(&current_path, &home));
        }
        EnvMode::Minimal { keep, set } => {
            cmd.env_clear();
            for (k, v) in minimal_env(&|k| std::env::var(k).ok(), keep, set) {
                cmd.env(k, v);
            }
        }
    }
}

/// 使い捨ての空のフォルダ（子プロセスの作業ディレクトリ用）。捨てるときに、中身ごと消す。
/// 場所は、OS の一時フォルダ（macOS では /var/folders/…。/tmp ではない）。
pub struct TempWorkdir {
    path: PathBuf,
}

impl TempWorkdir {
    pub fn new(prefix: &str) -> Result<Self> {
        // 並列に作っても、名前が衝突しないよう、プロセス内の連番を足す（時刻だけだと、同じ値になりうる）
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = std::env::temp_dir().join(format!("{}-{}-{}-{}", prefix, std::process::id(), nanos, seq));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .with_context(|| crate::tf!("作業フォルダを作れませんでした: {}", "Could not create the working folder: {}", path.display()))?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&path).with_context(|| crate::tf!("作業フォルダを作れませんでした: {}", "Could not create the working folder: {}", path.display()))?;
        Ok(TempWorkdir { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorkdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 子プロセスの出力を読み切って、終了を待つ。読み取りエラーのときは、固まらないよう 5 秒で止める。
async fn drive<F>(child: &mut Child, on_line: &mut F) -> Result<()>
where
    F: FnMut(Stream, &str),
{
    let stdout = child.stdout.take().context(crate::tr!("stdout の取得に失敗しました", "Could not get stdout"))?;
    let stderr = child.stderr.take().context(crate::tr!("stderr の取得に失敗しました", "Could not get stderr"))?;

    let mut stdout_reader = BufReader::new(stdout).lines();
    let mut stderr_reader = BufReader::new(stderr).lines();

    let mut stdout_done = false;
    let mut stderr_done = false;
    let mut read_errors: Vec<String> = Vec::new();

    while !stdout_done || !stderr_done {
        tokio::select! {
            line = stdout_reader.next_line(), if !stdout_done => {
                match line {
                    Ok(Some(l)) => on_line(Stream::Stdout, &l),
                    Ok(None) => stdout_done = true,
                    Err(e) => {
                        let err_msg = crate::tf!("stdout 読み取りエラー: {}", "Error reading stdout: {}", e);
                        on_line(Stream::Notice, &format!("[{}]", err_msg));
                        read_errors.push(err_msg);
                        stdout_done = true;
                    }
                }
            }
            err_line = stderr_reader.next_line(), if !stderr_done => {
                match err_line {
                    Ok(Some(l)) => on_line(Stream::Stderr, &l),
                    Ok(None) => stderr_done = true,
                    Err(e) => {
                        let err_msg = crate::tf!("stderr 読み取りエラー: {}", "Error reading stderr: {}", e);
                        on_line(Stream::Notice, &format!("[{}]", err_msg));
                        read_errors.push(err_msg);
                        stderr_done = true;
                    }
                }
            }
        }
    }

    // 読み取りエラーが起きた場合は子プロセスが詰まって固まらないようタイムアウト付きで待機し、超過時は停止する
    let status = if !read_errors.is_empty() {
        match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            Ok(wait_res) => wait_res.context(crate::tr!("プロセスの終了待機に失敗しました", "Failed waiting for the process"))?,
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                bail!(
                    "{}", crate::tf!("AI 出力の読み取りエラー後にプロセスが応答せずタイムアウト終了しました: {}", "The process did not respond after an output read error and was killed: {}",
                    read_errors.join("; ")));
            }
        }
    } else {
        child.wait().await.context(crate::tr!("プロセスの終了待機に失敗しました", "Failed waiting for the process"))?
    };

    if !read_errors.is_empty() {
        bail!(
            "{}", crate::tf!("AI 出力の読み取り中にエラーが発生しました（終了コード: {:?}）: {}", "Error while reading AI output (exit code: {:?}): {}",
            status.code(),
            read_errors.join("; ")));
    }

    if !status.success() {
        bail!("{}", crate::tf!("コマンドが異常終了しました（コード: {:?}）", "The command failed (code: {:?})", status.code()));
    }

    Ok(())
}

/// コマンドを実行し、行ごとに出力を渡す。標準入力・作業フォルダ・環境・制限時間を指定できる。
/// 中断の合図は、Ctrl-C（専用のプロセスグループのときだけ待ち受ける）。
pub async fn run_command<F>(program: &str, args: &[String], opts: &RunOptions, on_line: F) -> Result<()>
where
    F: FnMut(Stream, &str),
{
    run_command_with_interrupt(program, args, opts, on_line, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
}

/// `run_command` の本体。中断の合図を、外から差し込める（テストで、本物のシグナルを使わずに、中断の分岐を確かめるため）。
/// 合図は、`own_process_group` のときだけ待ち受ける。
async fn run_command_with_interrupt<F, I>(program: &str, args: &[String], opts: &RunOptions, mut on_line: F, interrupt: I) -> Result<()>
where
    F: FnMut(Stream, &str),
    I: std::future::Future<Output = ()>,
{
    let mut cmd = Command::new(program);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    match &opts.stdin {
        StdinMode::Inherit => {}
        StdinMode::Null => {
            cmd.stdin(Stdio::null());
        }
        StdinMode::Text(_) => {
            cmd.stdin(Stdio::piped());
        }
    }
    if let Some(dir) = &opts.cwd {
        cmd.current_dir(dir);
    }
    #[cfg(unix)]
    if opts.own_process_group {
        cmd.process_group(0);
    }
    apply_env(&mut cmd, &opts.env);

    let mut child = cmd
        .spawn()
        .with_context(|| crate::tf!("コマンド '{}' の起動に失敗しました", "Could not start the command '{}'", program))?;

    // 標準入力は、別のタスクで書く（大きな入力で、出力の読み取りと詰まり合わないように）。
    // 子が先に終わって書けなくなっても（BrokenPipe）、エラーにしない。
    if let StdinMode::Text(text) = &opts.stdin {
        if let Some(mut stdin) = child.stdin.take() {
            let data = text.clone().into_bytes();
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
                let _ = stdin.shutdown().await;
            });
        }
    }

    enum Ended {
        Done(Result<()>),
        TimedOut,
        Interrupted,
    }
    let ended = {
        let driven = drive(&mut child, &mut on_line);
        let timed = async {
            match opts.timeout {
                Some(limit) => match tokio::time::timeout(limit, driven).await {
                    Ok(r) => Ended::Done(r),
                    Err(_) => Ended::TimedOut,
                },
                None => Ended::Done(driven.await),
            }
        };
        if opts.own_process_group {
            tokio::select! {
                e = timed => e,
                _ = interrupt => Ended::Interrupted,
            }
        } else {
            timed.await
        }
    };
    match ended {
        Ended::Done(r) => r,
        Ended::TimedOut => {
            kill_tree(&mut child, opts.own_process_group).await;
            bail!("{}", crate::tf!("制限時間（{} 秒）を超えたため、停止しました", "Stopped: it exceeded the time limit ({} s)", opts.timeout.map(|d| d.as_secs_f32()).unwrap_or(0.0)));
        }
        Ended::Interrupted => {
            kill_tree(&mut child, opts.own_process_group).await;
            bail!("{}", crate::tr!("中断しました（Ctrl-C）。子プロセスを止めました", "Interrupted (Ctrl-C). Stopped the child processes"));
        }
    }
}

/// 子を止める。専用のプロセスグループなら、グループ全体（孫を含む）を止める。
async fn kill_tree(child: &mut Child, own_process_group: bool) {
    #[cfg(unix)]
    if own_process_group {
        if let Some(pid) = child.id() {
            // グループ ID は、子の pid と同じ（process_group(0)）。`kill -KILL -- -<pgid>`
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--"])
                .arg(format!("-{}", pid))
                .status();
        }
    }
    #[cfg(not(unix))]
    let _ = own_process_group;
    let _ = child.kill().await;
    let _ = child.wait().await;
}

/// 出力を、標準出力と標準エラーに分けて、最後にまとめて返す。
#[derive(Debug, Clone, Default)]
pub struct Captured {
    pub stdout: String,
    pub stderr: String,
}

pub async fn run_capture(program: &str, args: &[String], opts: &RunOptions) -> Result<Captured> {
    let mut cap = Captured::default();
    let res = run_command(program, args, opts, |stream, line| {
        let buf = match stream {
            Stream::Stdout => &mut cap.stdout,
            Stream::Stderr | Stream::Notice => &mut cap.stderr,
        };
        buf.push_str(line);
        buf.push('\n');
    })
    .await;
    match res {
        Ok(()) => Ok(cap),
        Err(e) => {
            let tail: String = cap.stderr.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
            if tail.trim().is_empty() {
                Err(e)
            } else {
                Err(e.context(crate::tf!("標準エラーの末尾: {}", "End of standard error: {}", tail.trim())))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_execute_invalid_utf8_returns_read_error() {
        let (program, args) = sh("printf '\\377\\n'");
        let res = run_command(&program, &args, &RunOptions::default(), |_, _| {}).await;

        assert!(res.is_err(), "不正 UTF-8 読み取り時は Err を返すこと");
        let err_str = res.unwrap_err().to_string();
        assert!(err_str.contains("読み取り"), "エラーに読み取り失敗理由が含まれること: {}", err_str);
    }

    // ---- 隔離実行（stdin・cwd・環境・制限時間） ----

    fn sh(script: &str) -> (String, Vec<String>) {
        ("sh".to_string(), vec!["-c".to_string(), script.to_string()])
    }

    #[test]
    fn test_minimal_env_drops_secrets_and_fixes_path() {
        let parent = |k: &str| -> Option<String> {
            match k {
                "HOME" => Some("/Users/x".into()),
                "LANG" => Some("ja_JP.UTF-8".into()),
                "PATH" => Some("/evil/bin:/usr/bin".into()),
                "GITHUB_TOKEN" => Some("ghp_secret".into()),
                "ANTHROPIC_API_KEY" => Some("sk-ant-secret".into()),
                "AWS_SECRET_ACCESS_KEY" => Some("aws".into()),
                _ => None,
            }
        };
        let env: BTreeMap<_, _> = minimal_env(&parent, &[], &[]).into_iter().collect();
        assert_eq!(env.get("HOME").map(String::as_str), Some("/Users/x"));
        assert_eq!(env.get("LANG").map(String::as_str), Some("ja_JP.UTF-8"));
        assert!(!env.contains_key("GITHUB_TOKEN"));
        assert!(!env.contains_key("ANTHROPIC_API_KEY"));
        assert!(!env.contains_key("AWS_SECRET_ACCESS_KEY"));
        let path = env.get("PATH").unwrap();
        assert!(!path.contains("/evil"), "親の PATH は引き継がない: {}", path);
        assert!(path.starts_with("/Users/x/.local/bin:"), "{}", path);

        // 明示した名前だけ、親から写す。`set` が優先。PATH も指定できる
        let env: BTreeMap<_, _> = minimal_env(
            &parent,
            &["ANTHROPIC_API_KEY".to_string(), "=bad".to_string(), "".to_string()],
            &[("HOME".to_string(), "/tmp/h".to_string())],
        )
        .into_iter()
        .collect();
        assert_eq!(env.get("ANTHROPIC_API_KEY").map(String::as_str), Some("sk-ant-secret"));
        assert_eq!(env.get("HOME").map(String::as_str), Some("/tmp/h"));
        assert!(env.get("PATH").unwrap().starts_with("/tmp/h/.local/bin:"));
        assert!(!env.contains_key("=bad"));
    }

    #[tokio::test]
    async fn test_minimal_env_hides_parent_variable_from_child_but_inherit_shows_it() {
        let name = format!("MRTRIAL_TEST_SECRET_{}", std::process::id());
        std::env::set_var(&name, "leak-me");
        let (prog, args) = sh("env");

        let minimal = RunOptions {
            stdin: StdinMode::Null,
            env: EnvMode::Minimal { keep: vec![], set: vec![] },
            ..RunOptions::default()
        };
        let out = run_capture(&prog, &args, &minimal).await.unwrap();
        assert!(!out.stdout.contains("leak-me"), "最小の環境に、親の変数が漏れた: {}", out.stdout);
        assert!(out.stdout.contains("PATH="));

        let inherit = RunOptions { stdin: StdinMode::Null, ..RunOptions::default() };
        let out = run_capture(&prog, &args, &inherit).await.unwrap();
        assert!(out.stdout.contains("leak-me"));

        // 名前を明示すれば渡る
        let keep = RunOptions {
            stdin: StdinMode::Null,
            env: EnvMode::Minimal { keep: vec![name.clone()], set: vec![] },
            ..RunOptions::default()
        };
        let out = run_capture(&prog, &args, &keep).await.unwrap();
        assert!(out.stdout.contains("leak-me"));
        std::env::remove_var(&name);
    }

    #[tokio::test]
    async fn test_cwd_is_empty_temp_workdir_and_removed_on_drop() {
        let wd = TempWorkdir::new("mrtrial-test").unwrap();
        let path = wd.path().to_path_buf();
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0, "空のフォルダであること");
        assert!(!path.starts_with("/tmp"), "/tmp には作らない: {}", path.display());

        let opts = RunOptions { stdin: StdinMode::Null, cwd: Some(path.clone()), ..RunOptions::default() };
        let (prog, args) = sh("pwd; ls -A | wc -l");
        let out = run_capture(&prog, &args, &opts).await.unwrap();
        let mut lines = out.stdout.lines();
        let pwd = std::fs::canonicalize(lines.next().unwrap()).unwrap();
        assert_eq!(pwd, std::fs::canonicalize(&path).unwrap());
        assert_eq!(lines.next().unwrap().trim(), "0");

        drop(wd);
        assert!(!path.exists(), "捨てたら、フォルダごと消える");
    }

    #[tokio::test]
    async fn test_stdin_text_roundtrip_large_input_does_not_deadlock() {
        // 出力の読み取りと、入力の書き込みが詰まり合わないこと（1 MB 超）
        let big = "あいう abc 123\n".repeat(80_000);
        let opts = RunOptions { stdin: StdinMode::Text(big.clone()), timeout: Some(Duration::from_secs(20)), ..RunOptions::default() };
        let out = run_capture("cat", &[], &opts).await.unwrap();
        assert_eq!(out.stdout.len(), big.len());
        assert_eq!(out.stdout, big);
    }

    #[tokio::test]
    async fn test_stdin_null_gives_immediate_eof_and_unread_stdin_is_not_an_error() {
        let opts = RunOptions { stdin: StdinMode::Null, timeout: Some(Duration::from_secs(5)), ..RunOptions::default() };
        let out = run_capture("cat", &[], &opts).await.unwrap();
        assert_eq!(out.stdout, "");

        // 子が入力を読まずに終わっても、書き込み側の失敗（BrokenPipe）はエラーにならない
        let big = "x".repeat(2_000_000);
        let opts = RunOptions { stdin: StdinMode::Text(big), timeout: Some(Duration::from_secs(10)), ..RunOptions::default() };
        let (prog, args) = sh("echo done");
        let out = run_capture(&prog, &args, &opts).await.unwrap();
        assert_eq!(out.stdout.trim(), "done");
    }

    #[tokio::test]
    async fn test_timeout_kills_child_and_reports() {
        let opts = RunOptions { stdin: StdinMode::Null, timeout: Some(Duration::from_millis(300)), ..RunOptions::default() };
        let (prog, args) = sh("sleep 30");
        let started = std::time::Instant::now();
        let err = run_capture(&prog, &args, &opts).await.unwrap_err().to_string();
        assert!(err.contains("制限時間"), "{}", err);
        assert!(started.elapsed() < Duration::from_secs(10), "待ち続けない");
    }

    #[tokio::test]
    async fn test_capture_separates_streams_and_attaches_stderr_tail_on_failure() {
        let opts = RunOptions { stdin: StdinMode::Null, ..RunOptions::default() };
        let (prog, args) = sh("echo out; echo err >&2");
        let out = run_capture(&prog, &args, &opts).await.unwrap();
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");

        let (prog, args) = sh("echo boom >&2; exit 7");
        let err = format!("{:#}", run_capture(&prog, &args, &opts).await.unwrap_err());
        assert!(err.contains("異常終了") && err.contains("boom"), "{}", err);
    }

    #[test]
    fn test_augmented_path_keeps_legacy_format() {
        assert_eq!(
            augmented_path("/usr/bin", "/Users/x"),
            "/Users/x/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin"
        );
    }

    #[tokio::test]
    async fn test_own_process_group_timeout_kills_grandchildren() {
        let dir = TempWorkdir::new("mrtrial-test-pg").unwrap();
        let pidfile = dir.path().join("grandchild.pid");
        // 孫（sleep）を作って待つスクリプト。直接の子だけ止めても、孫は残る
        let script = format!("sleep 31 & echo $! > '{}'; wait", pidfile.display());
        let (prog, args) = sh(&script);
        let opts = RunOptions {
            stdin: StdinMode::Null,
            timeout: Some(Duration::from_millis(500)),
            own_process_group: true,
            ..RunOptions::default()
        };
        let err = run_capture(&prog, &args, &opts).await.unwrap_err().to_string();
        assert!(err.contains("制限時間"), "{err}");
        let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        // kill -0 で生存確認。止まるまで少し待つ
        let mut alive = true;
        for _ in 0..20 {
            alive = std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!alive, "孫プロセス {} が残っている", pid);
    }

    #[test]
    fn test_temp_workdir_names_do_not_collide_when_created_in_parallel() {
        let handles: Vec<_> = (0..16)
            .map(|_| std::thread::spawn(|| TempWorkdir::new("mrtrial-test-par").map(|w| w.path().to_path_buf())))
            .collect();
        let mut paths = Vec::new();
        for h in handles {
            paths.push(h.join().unwrap().expect("並列でも作れる"));
        }
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 16, "名前が衝突しない");
    }

    #[tokio::test]
    async fn test_interrupt_branch_kills_the_child_and_its_grandchildren() {
        let dir = TempWorkdir::new("mrtrial-test-int").unwrap();
        let pidfile = dir.path().join("grandchild.pid");
        let script = format!("sleep 31 & echo $! > '{}'; wait", pidfile.display());
        let (prog, args) = sh(&script);
        let opts = RunOptions { stdin: StdinMode::Null, own_process_group: true, ..RunOptions::default() };
        // 孫が起動してから、中断の合図を出す（本物のシグナルは、同時に動く他のテストを巻き込むので、使わない）
        let pf = pidfile.clone();
        let interrupt = async move {
            for _ in 0..100 {
                if pf.exists() && !std::fs::read_to_string(&pf).unwrap_or_default().trim().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let t = std::time::Instant::now();
        let err = run_command_with_interrupt(&prog, &args, &opts, |_, _| {}, interrupt).await.unwrap_err().to_string();
        assert!(err.contains("中断しました"), "{err}");
        assert!(t.elapsed() < Duration::from_secs(10), "31 秒の sleep を待たずに戻る");
        let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        let mut alive = true;
        for _ in 0..20 {
            alive = std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!alive, "中断のあとも、孫プロセス {} が残っている", pid);
    }

    #[tokio::test]
    async fn test_interrupt_is_ignored_when_not_in_own_process_group() {
        // 専用のプロセスグループでないときは、中断の合図を待ち受けない（従来どおり）。合図がすぐ出ても、最後まで走る
        let (prog, args) = sh("echo done");
        let opts = RunOptions { stdin: StdinMode::Null, own_process_group: false, ..RunOptions::default() };
        let mut lines = Vec::new();
        run_command_with_interrupt(&prog, &args, &opts, |_, l| lines.push(l.to_string()), async {}).await.unwrap();
        assert_eq!(lines, vec!["done"]);
    }
}
