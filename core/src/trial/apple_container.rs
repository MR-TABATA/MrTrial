//! Apple Container（`container` コマンド）による隔離の実装。
//!
//! **この実装は、コマンドの組み立てと出力の読み取りを、偽の `container` で確かめただけ。本物のコンテナでは、まだ動かしていない。**
//! `--help` で実在を確かめたもの: create（--name・--label・--cpus・--memory）・start・exec・stop（-t）・delete（--force）・list（--all・--quiet）。
//! 実機で未確認のもの: `image inspect` の使い方・`exec` が内側の終了コードを返すか・`sleep infinity` が使えるか。
//!
//! 守っていること:
//! - 自分の名前（`mrtrial-<数字>`）のコンテナしか、止めない・消さない（`stop_and_delete` は、他の名前を拒否する）
//! - 環境変数・マウント・ポートは、1 つも渡さない（`create` の引数に、その枠が無い）。付けるネットワークは、自分が作った `--internal` のものだけ
//! - 子プロセスは、別のプロセスグループで動かす（端末の Ctrl-C が、片付けの前に、子を殺さないように）。時間切れ・中断で、グループごと止める
//! - 注意: `container exec` のクライアントを止めても、**コンテナの中のプロセスは止まらない**。コンテナごと消すことで止める（片付けの段階）

use super::isolation::{ContainerSpec, ExecOutcome, Isolation, NAME_PREFIX, OWNER_LABEL, SERVER_LOG};
use super::isolation::{needs_repo, REPO_DIR};
use anyhow::{anyhow, bail, Result};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 1 回の実行で、メモリに持つ出力の上限（末尾だけ）。出力が大きくても、止まらず、溜め込まない
const KEEP_BYTES: usize = 1_048_576;

/// コマンドを実行する作業ディレクトリ。**必ず指定する**: イメージに `WORKDIR` が無い（node など）と `/` になり、
/// `npm install <名前>` が `Tracker "idealTree" already exists` で失敗する（2026-12-12 実機で再現。`/tmp` なら、
/// `npm install`・`npx`・`npm install -g` が成功）。`/tmp` は、どのイメージにも、あるはず。
const EXEC_WORKDIR: &str = "/tmp";

/// `container exec` は、コンテナ ID より後ろの語を、すべて中のコマンドへ渡す（2026-12-15 実機・`container` 1.4.1:
/// `echo --help -h --version -i -t -d -e X=1 --env Y=2 -w / -u 0 --debug` が、そのまま出た）。
/// 先頭の語（実行するプログラム）だけは、`-` で始まるものを断る
fn ambiguous_arg(argv: &[String]) -> Option<&String> {
    argv.first().filter(|a| a.starts_with('-'))
}

fn workdir_for(argv: &[String]) -> &'static str {
    if needs_repo(argv) { REPO_DIR } else { EXEC_WORKDIR }
}

#[derive(Debug, Clone)]
pub struct Timeouts {
    pub create: Duration,
    pub start: Duration,
    pub stop: Duration,
    pub delete: Duration,
    pub list: Duration,
    pub inspect: Duration,
}

impl Default for Timeouts {
    /// 初期値（未計測）。create は、イメージの取得を含みうるので長い
    fn default() -> Self {
        Timeouts {
            create: Duration::from_secs(900),
            start: Duration::from_secs(120),
            stop: Duration::from_secs(30),
            delete: Duration::from_secs(60),
            list: Duration::from_secs(30),
            inspect: Duration::from_secs(30),
        }
    }
}

pub struct AppleContainer {
    program: String,
    data_dir: Option<PathBuf>,
    interrupt: Arc<AtomicBool>,
    timeouts: Timeouts,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u32>,
    /// あるときだけ、`exec` に中継の宛先を環境変数で渡す
    proxy: std::sync::Mutex<Option<std::net::SocketAddr>>,
}

struct Raw {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
    duration_ms: i64,
}

impl AppleContainer {
    pub fn new(program: &str, interrupt: Arc<AtomicBool>) -> Self {
        let data_dir = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/com.apple.container"));
        AppleContainer {
            program: program.to_string(),
            data_dir,
            interrupt,
            timeouts: Timeouts::default(),
            cpus: None,
            memory_mb: None,
            proxy: std::sync::Mutex::new(None),
        }
    }

    /// `exec` に足す、中継の宛先の環境変数（中継が無ければ、空）。渡すのは、この宛先だけ
    fn proxy_env_args(&self) -> Vec<String> {
        let Some(a) = *self.proxy.lock().unwrap_or_else(|e| e.into_inner()) else { return vec![] };
        let url = format!("http://{}", a);
        let mut v = Vec::new();
        for k in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
            v.extend([s("--env"), format!("{}={}", k, url)]);
        }
        // 中継を通さない宛先は、コンテナの中の自分自身だけ
        v.extend([s("--env"), s("no_proxy=localhost,127.0.0.1"), s("--env"), s("NO_PROXY=localhost,127.0.0.1")]);
        v
    }

    #[cfg(test)]
    fn with_data_dir(mut self, d: Option<PathBuf>) -> Self {
        self.data_dir = d;
        self
    }

    #[cfg(test)]
    fn with_timeouts(mut self, t: Timeouts) -> Self {
        self.timeouts = t;
        self
    }

    fn run_raw(&self, args: &[String], timeout: Duration, watch_interrupt: bool) -> Result<Raw> {
        let started = Instant::now();
        let mut child = Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| anyhow!("{}", crate::tf!("{} を起動できませんでした: {}", "Could not start {}: {}", self.program, e)))?;
        let out_t = drain_tail(child.stdout.take());
        let err_t = drain_tail(child.stderr.take());
        let mut timed_out = false;
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break Some(st);
            }
            if watch_interrupt && self.interrupt.load(Ordering::SeqCst) {
                break None; // 中断。`interrupted()` で、呼び出し側が知る
            }
            if started.elapsed() >= timeout {
                timed_out = true;
                break None;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        if status.is_none() {
            kill_group(child.id());
            let _ = child.wait();
        }
        let stdout = out_t.join().unwrap_or_default();
        let stderr = err_t.join().unwrap_or_default();
        Ok(Raw {
            code: status.and_then(|s| s.code()),
            stdout,
            stderr,
            timed_out,
            duration_ms: started.elapsed().as_millis() as i64,
        })
    }

    /// 0 で終わらなければエラー（標準エラーの末尾つき）
    fn run_ok(&self, args: &[String], timeout: Duration) -> Result<Raw> {
        let r = self.run_raw(args, timeout, false)?;
        if r.timed_out {
            bail!("{}", crate::tf!("`{} {}` が、時間切れになりました", "`{} {}` timed out", self.program, args.first().map(|s| s.as_str()).unwrap_or("")));
        }
        if r.code != Some(0) {
            bail!(
                "{}", crate::tf!("`{} {}` が、{} で終わりました: {}", "`{} {}` ended with {}: {}",
                self.program,
                args.first().map(|s| s.as_str()).unwrap_or(""),
                r.code.map(|c| crate::tf!("終了コード {}", "exit code {}", c)).unwrap_or_else(|| crate::tr!("シグナルで中断（終了コードなし）", "a signal (no exit code)").to_string()),
                r.stderr.trim().chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect::<String>()));
        }
        Ok(r)
    }
}

impl AppleContainer {
    /// README や compose は `127.0.0.1:3000:3000` と書くことが多く、そのままでは VM の外から届かない
    /// （2026-12-14 実機）。公開するポートだけ、VM の入口から VM の中の 127.0.0.1 へ転送する
    fn forward_loopback(&self, name: &str, port: u16) -> Result<()> {
        let rule = format!(
            "sysctl -w net.ipv4.conf.eth0.route_localnet=1 && iptables -t nat -I PREROUTING -i eth0 -p tcp --dport {port} -j DNAT --to-destination 127.0.0.1:{port}"
        );
        self.run_ok(&[s("exec"), name.to_string(), s("sh"), s("-c"), rule], self.timeouts.start)?;
        Ok(())
    }

    /// VM の中の dockerd が、返事をするまで待つ
    fn wait_for_docker(&self, name: &str) -> Result<()> {
        let until = Instant::now() + self.timeouts.start;
        loop {
            let r = self.run_raw(&[s("exec"), name.to_string(), s("docker"), s("info")], self.timeouts.inspect, true)?;
            if r.code == Some(0) {
                return Ok(());
            }
            if self.interrupt.load(std::sync::atomic::Ordering::SeqCst) || Instant::now() >= until {
                let log = self.run_raw(&[s("logs"), name.to_string()], self.timeouts.inspect, false)?;
                let tail: Vec<&str> = log.stdout.lines().chain(log.stderr.lines()).rev().take(5).collect();
                bail!("{}", crate::tf!("コンテナの中の Docker が、起動しませんでした: {}", "Docker did not start inside the container: {}", tail.into_iter().rev().collect::<Vec<_>>().join(" / ")));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn s(v: &str) -> String {
    v.to_string()
}

/// 自分の名前か（`mrtrial-` ＋ 数字だけ）。他のコンテナを、止めない・消さないための砦
/// `container network inspect` の JSON（配列の先頭の `status.ipv4Gateway`）から、ゲートウェイのアドレスを取り出す（1.8.0 の出力で確認）
fn parse_gateway(json: &str) -> Result<std::net::IpAddr> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| anyhow::anyhow!("{}", crate::tf!("ネットワークの情報を読めませんでした: {}", "Could not read the network info: {}", e)))?;
    let gw = v.get(0).and_then(|n| n["status"]["ipv4Gateway"].as_str()).ok_or_else(|| anyhow::anyhow!("{}", crate::tr!("ネットワークの情報に、ゲートウェイがありません", "The network info has no gateway")))?;
    let ip: std::net::IpAddr = gw.parse().map_err(|_| anyhow::anyhow!("{}", crate::tf!("ゲートウェイのアドレスが不正です: {}", "Invalid gateway address: {}", gw)))?;
    // 待ち受けるのは、Mac 側のゲートウェイだけ（全部の口・ループバックは使わない）
    if ip.is_unspecified() || ip.is_loopback() {
        bail!("{}", crate::tf!("ゲートウェイのアドレスが想定外です: {}", "Unexpected gateway address: {}", ip));
    }
    Ok(ip)
}

fn is_own_name(name: &str) -> bool {
    name.strip_prefix(NAME_PREFIX).map_or(false, |rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn kill_group(pid: u32) {
    let _ = Command::new("kill").args(["-KILL", "--"]).arg(format!("-{}", pid)).status();
}

/// パイプを読み切って、末尾の `KEEP_BYTES` だけ持つ（読み切らないと、子が書き込みで止まる）。
fn drain_tail<R: Read + Send + 'static>(r: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let Some(mut r) = r else { return String::new() };
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > KEEP_BYTES * 2 {
                        let cut = buf.len() - KEEP_BYTES;
                        buf.drain(..cut);
                    }
                }
            }
        }
        if buf.len() > KEEP_BYTES {
            let cut = buf.len() - KEEP_BYTES;
            buf.drain(..cut);
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

impl Isolation for AppleContainer {
    fn name(&self) -> &str {
        "Apple Container"
    }

    /// `container image inspect <image>` が 0 で終わるか。**書式は未確認**（サービスが止まっていると `--help` も出ない）。
    /// 失敗は「手元に無い」と扱う（承認の画面に、取得の注意が出るだけで、安全側）。
    fn image_present(&self, image: &str) -> Result<bool> {
        let r = self.run_raw(&[s("image"), s("inspect"), s(image)], self.timeouts.inspect, false)?;
        Ok(!r.timed_out && r.code == Some(0))
    }

    fn create_and_start(&self, spec: &ContainerSpec) -> Result<()> {
        if !is_own_name(&spec.name) {
            bail!("{}", crate::tf!("コンテナの名前が、決まりに合いません: {}", "Container name breaks the rules: {}", spec.name));
        }
        let mut args = vec![s("create"), s("--name"), spec.name.clone(), s("--label"), s(OWNER_LABEL)];
        if let Some(c) = spec.cpus.or(self.cpus) {
            args.extend([s("--cpus"), c.to_string()]);
        }
        // Docker を中で動かすときは、指定が無ければ 4 GB（初期値・未計測）
        if let Some(m) = spec.memory_mb.or(self.memory_mb).or(spec.nested_docker.then_some(4096)) {
            args.extend([s("--memory"), format!("{}M", m)]);
        }
        if let Some(p) = spec.publish {
            if p.host_port < 1024 || p.container_port == 0 {
                bail!("{}", crate::tf!("公開するポートが不正です（ホスト側は 1024 以上、コンテナ側は 1 以上）: {}:{}", "Invalid port to publish (host: 1024 or higher, container: 1 or higher): {}:{}", p.host_port, p.container_port));
            }
            // ホスト側は 127.0.0.1 固定（実機で、LAN 側のアドレスからは届かないことを確認: server-trial.md §3）
            args.extend([s("--publish"), format!("127.0.0.1:{}:{}", p.host_port, p.container_port)]);
        }
        if let Some(n) = &spec.network {
            if !is_own_name(n) {
                bail!("{}", crate::tf!("ネットワークの名前が、決まりに合いません: {}", "Network name breaks the rules: {}", n));
            }
            args.extend([s("--network"), n.clone()]);
        }
        if let Some(m) = &spec.sample {
            for (dir, target, extra) in [(&m.input, super::sample::IN_DIR, ",readonly"), (&m.work, super::sample::OUT_DIR, "")] {
                let d = dir.to_str().filter(|d| !d.contains(',')).ok_or_else(|| anyhow::anyhow!("{}", crate::tf!("このフォルダは、マウントできません（名前に「,」がある）: {}", "This folder can't be mounted (its name has a ',' in it): {}", dir.display())))?;
                args.extend([s("--mount"), format!("type=bind,source={},target={}{}", d, target, extra)]);
            }
        }
        // 環境変数は渡さない（中継の宛先は、作るときには決まらないので、`exec` のたびに渡す）。マウントは、上の見本の 2 フォルダだけ。ポートは、`publish` があるときだけ。中身は、待つだけのプロセス（`sleep infinity` が、このイメージで使えるかは未確認）
        if spec.nested_docker {
            // dockerd は、/proc/sys への書き込みと権限が要る（2026-12-14 実機）。緩むのは、この VM の中だけ。
            // 待ち受けは、VM の中のソケットだけ（TCP には開けない）
            args.extend(["--platform", "linux/arm64", "--cap-add", "ALL", "--masked-path", "NONE", "--read-only-path", "NONE"].map(s));
            args.extend([spec.image.clone(), s("dockerd"), s("--host=unix:///var/run/docker.sock")]);
        } else {
            args.extend([spec.image.clone(), s("sleep"), s("infinity")]);
        }
        self.run_ok(&args, self.timeouts.create)?;
        self.run_ok(&[s("start"), spec.name.clone()], self.timeouts.start)?;
        if spec.nested_docker {
            self.wait_for_docker(&spec.name)?;
            if let Some(p) = spec.publish {
                self.forward_loopback(&spec.name, p.container_port)?;
            }
        }
        Ok(())
    }

    fn exec(&self, container: &str, argv: &[String], timeout: Duration) -> Result<ExecOutcome> {
        if !is_own_name(container) {
            bail!("{}", crate::tf!("自分のコンテナではありません: {}", "Not our container: {}", container));
        }
        if argv.is_empty() {
            bail!("{}", crate::tr!("実行するコマンドが空です", "The command to run is empty"));
        }
        if let Some(bad) = ambiguous_arg(argv) {
            bail!(
                "{}", crate::tf!("引数 `{}` は、`container exec` 自身のオプションと見分けが付かないので、実行しません（確かめるまで、安全側に倒しています）", "The argument `{}` can't be told apart from `container exec`'s own options, so it is not run (erring on the safe side until confirmed)",
                bad));
        }
        let mut args = vec![s("exec")];
        args.extend(self.proxy_env_args());
        args.extend([s("-w"), s(workdir_for(argv)), container.to_string()]);
        args.extend(argv.iter().cloned());
        let r = self.run_raw(&args, timeout, true)?;
        Ok(ExecOutcome { exit_code: r.code, timed_out: r.timed_out, stdout: r.stdout, stderr: r.stderr, duration_ms: r.duration_ms })
    }

    fn start_background(&self, container: &str, argv: &[String]) -> Result<()> {
        if !is_own_name(container) {
            bail!("{}", crate::tf!("自分のコンテナではありません: {}", "Not our container: {}", container));
        }
        if argv.is_empty() {
            bail!("{}", crate::tr!("実行するコマンドが空です", "The command to run is empty"));
        }
        if let Some(bad) = ambiguous_arg(argv) {
            bail!("{}", crate::tf!("引数 `{}` は、`container exec` 自身のオプションと見分けが付かないので、実行しません", "The argument `{}` can't be told apart from `container exec`'s own options, so it is not run", bad));
        }
        // 固定の包み: README のコマンドは、`"$@"` の引数として渡る（文字列として、シェルに解釈させない）。出力は固定のファイルへ
        let wrapper = format!("exec \"$@\" >{} 2>&1", SERVER_LOG);
        let mut args = vec![s("exec"), s("-d")];
        args.extend(self.proxy_env_args());
        args.extend([s("-w"), s(workdir_for(argv)), container.to_string(), s("sh"), s("-c"), wrapper, s("sh")]);
        args.extend(argv.iter().cloned());
        self.run_ok(&args, self.timeouts.start)?;
        Ok(())
    }

    fn read_server_log(&self, container: &str, tail_lines: usize) -> Result<String> {
        if !is_own_name(container) {
            bail!("{}", crate::tf!("自分のコンテナではありません: {}", "Not our container: {}", container));
        }
        let args = vec![s("exec"), container.to_string(), s("tail"), s("-n"), tail_lines.to_string(), s(SERVER_LOG)];
        let r = self.run_raw(&args, self.timeouts.inspect, false)?;
        if r.timed_out || r.code != Some(0) {
            bail!(
                "{}", crate::tf!("サーバーのログを読めませんでした（{}）: {}", "Could not read the server log ({}): {}",
                if r.timed_out { crate::tr!("時間切れ", "timed out").to_string() } else { crate::tf!("終了コード {}", "exit code {}", r.code.map_or(crate::tr!("なし", "none").to_string(), |c| c.to_string())) },
                r.stderr.trim()));
        }
        Ok(r.stdout)
    }

    fn stop_and_delete(&self, container: &str) -> Result<()> {
        if !is_own_name(container) {
            bail!("{}", crate::tf!("自分のコンテナではないので、止めも消しもしません: {}", "Not our container, so it is neither stopped nor deleted: {}", container));
        }
        // 止めるのは、失敗してよい（作れていない・もう止まっている、など）。消えたかは、一覧で確かめる
        let _ = self.run_raw(&[s("stop"), s("-t"), s("2"), container.to_string()], self.timeouts.stop, false);
        let del = self.run_raw(&[s("delete"), s("--force"), container.to_string()], self.timeouts.delete, false)?;
        if !del.timed_out && del.code == Some(0) {
            return Ok(());
        }
        // 消すのが失敗でも、もう無ければ、よい（例: 作れていなかった）
        if !self.list_owned()?.iter().any(|n| n == container) {
            return Ok(());
        }
        bail!("{}", crate::tf!("コンテナ {} を消せませんでした: {}", "Could not delete container {}: {}", container, del.stderr.trim()));
    }

    fn list_owned(&self) -> Result<Vec<String>> {
        let r = self.run_ok(&[s("list"), s("--all"), s("--quiet")], self.timeouts.list)?;
        Ok(r.stdout.lines().map(|l| l.trim()).filter(|l| is_own_name(l)).map(|l| l.to_string()).collect())
    }

    fn create_internal_network(&self, name: &str) -> Result<()> {
        if !is_own_name(name) {
            bail!("{}", crate::tf!("ネットワークの名前が、決まりに合いません: {}", "Network name breaks the rules: {}", name));
        }
        self.run_ok(&[s("network"), s("create"), s("--internal"), s("--label"), s(OWNER_LABEL), name.to_string()], self.timeouts.start)?;
        Ok(())
    }

    fn delete_network(&self, name: &str) -> Result<()> {
        if !is_own_name(name) {
            bail!("{}", crate::tf!("自分のネットワークではないので、消しません: {}", "Not our network, so it is not deleted: {}", name));
        }
        let del = self.run_raw(&[s("network"), s("delete"), name.to_string()], self.timeouts.delete, false)?;
        if !del.timed_out && del.code == Some(0) {
            return Ok(());
        }
        // 消すのが失敗でも、もう無ければ、よい（例: 作れていなかった）
        if !self.list_owned_networks()?.iter().any(|n| n == name) {
            return Ok(());
        }
        bail!("{}", crate::tf!("ネットワーク {} を消せませんでした: {}", "Could not delete network {}: {}", name, del.stderr.trim()));
    }

    fn set_exec_proxy(&self, addr: Option<std::net::SocketAddr>) {
        *self.proxy.lock().unwrap_or_else(|e| e.into_inner()) = addr;
    }

    fn network_gateway(&self, name: &str) -> Result<std::net::IpAddr> {
        if !is_own_name(name) {
            bail!("{}", crate::tf!("自分のネットワークではないので、調べません: {}", "Not our network, so it is not inspected: {}", name));
        }
        let r = self.run_ok(&[s("network"), s("inspect"), name.to_string()], self.timeouts.list)?;
        parse_gateway(&r.stdout)
    }

    fn list_owned_networks(&self) -> Result<Vec<String>> {
        let r = self.run_ok(&[s("network"), s("list"), s("--quiet")], self.timeouts.list)?;
        Ok(r.stdout.lines().map(|l| l.trim()).filter(|l| is_own_name(l)).map(|l| l.to_string()).collect())
    }

    /// データ置き場の容量。`du -sk`（割り当て済みのブロック。手作業の試用で測った方法と同じ）。
    fn data_size_kb(&self) -> Option<u64> {
        let dir = self.data_dir.as_ref()?;
        let out = Command::new("du").arg("-sk").arg(dir).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout).split_whitespace().next()?.parse().ok()
    }

    fn interrupted(&self) -> bool {
        self.interrupt.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_runner::TempWorkdir;
    use std::os::unix::fs::PermissionsExt;

    /// 偽の `container`: 引数を記録し、サブコマンドごとに決まった動きをする。
    struct Fake {
        dir: TempWorkdir,
        bin: String,
    }

    impl Fake {
        fn new() -> Self {
            let dir = TempWorkdir::new("mrtrial-test-ac").unwrap();
            let log = dir.path().join("calls.log");
            let list = dir.path().join("list.txt");
            std::fs::write(&list, "").unwrap();
            std::fs::write(dir.path().join("net-list.txt"), "").unwrap();
            let script = format!(
                r#"#!/bin/sh
echo "$@" >> '{log}'
case "$1" in
  list)
    [ -f '{dir}/list-fails' ] && {{ echo "list broke" >&2; exit 1; }}
    [ -f '{dir}/list-slow' ] && sleep 30
    cat '{list}' ;;
  stop) [ -f '{dir}/stop-fails' ] && {{ echo "stop broke" >&2; exit 1; }}; exit 0 ;;
  create|start) exit 0 ;;
  logs) echo "boot line"; echo "failed to start daemon: no bridge" >&2; exit 0 ;;
  delete) [ -f '{dir}/delete-fails' ] && {{ echo "boom" >&2; exit 1; }}; exit 0 ;;
  image) [ -f '{dir}/image-present' ] && exit 0; exit 1 ;;
  network)
    case "$2" in
      list) [ -f '{dir}/netlist-fails' ] && {{ echo "netlist broke" >&2; exit 1; }}; cat '{dir}/net-list.txt' ;;
      create) [ -f '{dir}/netcreate-fails' ] && {{ echo "net create broke" >&2; exit 1; }}; exit 0 ;;
      inspect) [ -f '{dir}/netinspect-fails' ] && {{ echo "inspect broke" >&2; exit 1; }}; cat '{dir}/net-inspect.json' ;;
      delete) [ -f '{dir}/netdelete-fails' ] && {{ echo "net delete broke" >&2; exit 1; }}; exit 0 ;;
    esac ;;
  exec)
    shift
    [ "$1" = "-w" ] && shift && shift
    shift
    case "$*" in
      "docker info") [ -f '{dir}/docker-down' ] && exit 1; exit 0 ;;
      *server.log*) [ -f '{dir}/log-fails' ] && {{ echo "tail: cannot open" >&2; exit 1; }}; echo "log line"; exit 0 ;;
      *fail*) echo "bad thing" >&2; exit 3 ;;
      *slow*) sleep 30; exit 0 ;;
      *big*) head -c 3000000 /dev/zero | tr '\0' 'x'; echo END; exit 0 ;;
      *) echo "ran: $*"; exit 0 ;;
    esac ;;
esac
exit 0
"#,
                log = log.display(),
                list = list.display(),
                dir = dir.path().display()
            );
            let bin = dir.path().join("container");
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            Fake { bin: bin.display().to_string(), dir }
        }
        fn ac(&self) -> AppleContainer {
            AppleContainer::new(&self.bin, Arc::new(AtomicBool::new(false)))
        }
        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.path().join("calls.log"))
                .unwrap_or_default()
                .lines()
                .map(|l| l.to_string())
                .collect()
        }
        fn set_list(&self, names: &[&str]) {
            std::fs::write(self.dir.path().join("list.txt"), names.join("\n") + "\n").unwrap();
        }
        fn set_net_list(&self, names: &[&str]) {
            std::fs::write(self.dir.path().join("net-list.txt"), names.join("\n") + "\n").unwrap();
        }
        fn flag(&self, name: &str) {
            std::fs::write(self.dir.path().join(name), "").unwrap();
        }
    }

    fn spec(n: u32) -> ContainerSpec {
        ContainerSpec { name: format!("mrtrial-{}", n), image: "python:3.12-slim".into(), cpus: Some(2), memory_mb: Some(512), publish: None, nested_docker: false, sample: None, network: None }
    }

    #[test]
    fn create_and_start_builds_the_expected_commands_and_passes_nothing_else() {
        let f = Fake::new();
        f.ac().create_and_start(&spec(5)).unwrap();
        let calls = f.calls();
        assert_eq!(
            calls[0],
            "create --name mrtrial-5 --label mrtrial=1 --cpus 2 --memory 512M python:3.12-slim sleep infinity"
        );
        assert_eq!(calls[1], "start mrtrial-5");
        // 環境変数・マウント・ポート・ボリュームの引数が、1 つも無い
        for bad in ["--env", "-e ", "--mount", "--volume", "-v ", "--publish", "-p ", "--ssh", "--tmpfs", "--env-file"] {
            assert!(!calls[0].contains(bad), "{bad}");
        }
        // 名前の決まりに合わなければ、何も呼ばない
        let f2 = Fake::new();
        for bad in ["my-container", "mrtrial-", "mrtrial-5; rm", "mrtrial-5x", ""] {
            let mut sp = spec(1);
            sp.name = bad.into();
            assert!(f2.ac().create_and_start(&sp).is_err(), "{bad}");
        }
        assert!(f2.calls().is_empty());
    }

    #[test]
    fn a_docker_container_widens_only_its_own_vm_and_passes_no_host_folder() {
        let f = Fake::new();
        let sp = ContainerSpec { image: "docker:dind".into(), nested_docker: true, memory_mb: None, ..spec(9) };
        f.ac().create_and_start(&sp).unwrap();
        let calls = f.calls();
        assert_eq!(
            calls[0],
            "create --name mrtrial-9 --label mrtrial=1 --cpus 2 --memory 4096M --platform linux/arm64 --cap-add ALL --masked-path NONE --read-only-path NONE docker:dind dockerd --host=unix:///var/run/docker.sock"
        );
        for bad in ["--env", "-e ", "--mount", "--volume", "-v ", "--publish", "--ssh", "--env-file"] {
            assert!(!calls[0].contains(bad), "{bad}");
        }
        assert_eq!(calls[2], "exec mrtrial-9 docker info", "dockerd の返事を待つ");
        f.ac().exec("mrtrial-9", &["docker".into(), "compose".into(), "up".into(), "-d".into()], Duration::from_secs(10)).unwrap();
        assert_eq!(f.calls()[3], "exec -w /tmp/repo mrtrial-9 docker compose up -d");
    }

    #[test]
    fn sample_mounts_are_read_only_input_and_one_work_folder() {
        let sp = ContainerSpec { sample: Some(super::super::isolation::SampleMounts { input: "/a/in".into(), work: "/a/work".into() }), ..spec(3) };
        let f = Fake::new();
        f.ac().create_and_start(&sp).unwrap();
        let create = f.calls()[0].clone();
        assert!(create.contains("--mount type=bind,source=/a/in,target=/trial/in,readonly --mount type=bind,source=/a/work,target=/trial/out python"), "{create}");
        let bad = ContainerSpec { sample: Some(super::super::isolation::SampleMounts { input: "/a,b/in".into(), work: "/a/work".into() }), ..spec(4) };
        assert!(f.ac().create_and_start(&bad).is_err(), "区切り文字のあるフォルダは、マウントしない");
    }

    fn docker_spec(n: u32) -> ContainerSpec {
        ContainerSpec { image: "docker:dind".into(), nested_docker: true, ..spec(n) }
    }

    #[test]
    fn a_docker_daemon_that_never_answers_is_an_error_with_the_log_and_interrupt_stops_the_wait() {
        let f = Fake::new();
        f.flag("docker-down");
        let short = Timeouts { start: Duration::from_secs(1), ..Timeouts::default() };
        let t0 = Instant::now();
        let e = f.ac().with_timeouts(short).create_and_start(&docker_spec(3)).unwrap_err().to_string();
        assert!(e.contains("起動しませんでした") && e.contains("boot line") && e.contains("failed to start daemon: no bridge"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(10), "上限で抜ける");

        // 中断の指示があれば、起動の上限（長い）を待たずに抜ける
        let long = Timeouts { start: Duration::from_secs(60), ..Timeouts::default() };
        let ac = AppleContainer::new(&f.bin, Arc::new(AtomicBool::new(true))).with_timeouts(long);
        let t0 = Instant::now();
        assert!(ac.create_and_start(&docker_spec(4)).is_err());
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    }

    #[test]
    fn publishing_a_docker_server_forwards_to_the_vm_loopback_on_the_container_port() {
        let f = Fake::new();
        let mut sp = docker_spec(6);
        sp.publish = Some(crate::trial::isolation::Publish { host_port: 18080, container_port: 3000 });
        f.ac().create_and_start(&sp).unwrap();
        let calls = f.calls();
        assert!(calls[0].contains("--publish 127.0.0.1:18080:3000"), "{}", calls[0]);
        assert_eq!(calls[2], "exec mrtrial-6 docker info");
        assert_eq!(
            calls[3],
            "exec mrtrial-6 sh -c sysctl -w net.ipv4.conf.eth0.route_localnet=1 && iptables -t nat -I PREROUTING -i eth0 -p tcp --dport 3000 -j DNAT --to-destination 127.0.0.1:3000"
        );
        f.ac().start_background("mrtrial-6", &["docker".into(), "compose".into(), "up".into(), "-d".into()]).unwrap();
        let last = f.calls().pop().unwrap();
        assert!(last.starts_with("exec -d -w /tmp/repo mrtrial-6 sh -c ") && last.ends_with("docker compose up -d"), "{last}");
    }

    #[test]
    fn exec_passes_argv_as_is_and_returns_exit_code_and_streams() {
        let f = Fake::new();
        let o = f.ac().exec("mrtrial-5", &["pip".into(), "install".into(), "tiny slug".into()], Duration::from_secs(10)).unwrap();
        assert_eq!((o.exit_code, o.timed_out), (Some(0), false));
        assert_eq!(o.stdout.trim(), "ran: pip install tiny slug");
        assert_eq!(f.calls()[0], "exec -w /tmp mrtrial-5 pip install tiny slug", "作業ディレクトリを必ず指定する（npm が / で失敗するため）");
        let o = f.ac().exec("mrtrial-5", &["fail".into()], Duration::from_secs(10)).unwrap();
        assert_eq!(o.exit_code, Some(3));
        assert!(o.stderr.contains("bad thing"));
    }

    #[test]
    fn publish_is_bound_to_localhost_only_and_validated() {
        let f = Fake::new();
        let mut sp = spec(7);
        sp.publish = Some(crate::trial::isolation::Publish { host_port: 18080, container_port: 8000 });
        f.ac().create_and_start(&sp).unwrap();
        let c = &f.calls()[0];
        assert!(c.contains("--publish 127.0.0.1:18080:8000"), "{c}");
        // 0.0.0.0 や、アドレス無し（全部に公開）の形は、作れない
        assert!(!c.contains("0.0.0.0") && !c.contains("--publish 18080"), "{c}");
        // 不正なポートは、何も呼ばずに断る
        let f2 = Fake::new();
        for (h, cp) in [(80u16, 8000u16), (1023, 8000), (18080, 0)] {
            let mut sp = spec(8);
            sp.publish = Some(crate::trial::isolation::Publish { host_port: h, container_port: cp });
            assert!(f2.ac().create_and_start(&sp).is_err(), "{h}:{cp}");
        }
        assert!(f2.calls().is_empty());
        // publish が無ければ、-p は付かない（既存の試験と同じ）
        let f3 = Fake::new();
        f3.ac().create_and_start(&spec(9)).unwrap();
        assert!(!f3.calls()[0].contains("publish"));
    }

    #[test]
    fn start_background_wraps_argv_in_a_fixed_shell_and_reads_only_the_fixed_log() {
        let f = Fake::new();
        let ac = f.ac();
        ac.start_background("mrtrial-5", &["python".into(), "-m".into(), "http.server".into(), "8000; rm -rf /".into()]).unwrap();
        let c = &f.calls()[0];
        assert_eq!(
            c,
            "exec -d -w /tmp mrtrial-5 sh -c exec \"$@\" >/tmp/server.log 2>&1 sh python -m http.server 8000; rm -rf /",
            "コマンドは、`\"$@\"` の引数として渡る（包みの文字列には混ざらない）"
        );
        // 自分のものでないコンテナ・空のコマンド・紛らわしい引数は、何も呼ばずに断る
        let f2 = Fake::new();
        let ac2 = f2.ac();
        assert!(ac2.start_background("other", &["x".into()]).is_err());
        assert!(ac2.start_background("mrtrial-1", &[]).is_err());
        assert!(ac2.start_background("mrtrial-1", &["-e".into(), "X=1".into()]).is_err());
        assert!(ac2.read_server_log("other", 5).is_err());
        assert!(f2.calls().is_empty());
        // ログは、固定のパスの末尾だけを読む
        assert_eq!(f.ac().read_server_log("mrtrial-5", 20).unwrap().trim(), "log line");
        assert_eq!(f.calls()[1], "exec mrtrial-5 tail -n 20 /tmp/server.log");
    }

    #[test]
    fn a_failed_log_read_is_an_error_not_an_empty_log() {
        let f = Fake::new();
        f.flag("log-fails");
        let e = f.ac().read_server_log("mrtrial-5", 20).unwrap_err().to_string();
        assert!(e.contains("読めませんでした") && e.contains("終了コード 1") && e.contains("cannot open"), "{e}");
    }

    #[test]
    fn exec_refuses_foreign_containers_empty_commands_and_leading_flags() {
        let f = Fake::new();
        let ac = f.ac();
        assert!(ac.exec("other", &["ls".into()], Duration::from_secs(5)).is_err());
        assert!(ac.exec("mrtrial-1", &[], Duration::from_secs(5)).is_err());
        let e = ac.exec("mrtrial-1", &["--env".into(), "X=1".into()], Duration::from_secs(5)).unwrap_err();
        assert!(e.to_string().contains("見分けが付かない"), "{e}");
        assert!(f.calls().is_empty(), "何も呼んでいない");
        // プログラム名より後ろの語は、そのまま中へ渡る
        ac.exec("mrtrial-1", &["markitdown".into(), "--help".into()], Duration::from_secs(5)).unwrap();
        ac.exec("mrtrial-1", &["tool".into(), "-i".into(), "a.pdf".into()], Duration::from_secs(5)).unwrap();
        assert_eq!(f.calls(), ["exec -w /tmp mrtrial-1 markitdown --help", "exec -w /tmp mrtrial-1 tool -i a.pdf"]);
    }

    #[test]
    fn timeout_kills_the_process_group_quickly() {
        let f = Fake::new();
        let t = Instant::now();
        let o = f.ac().exec("mrtrial-5", &["slow".into()], Duration::from_millis(300)).unwrap();
        assert!(o.timed_out && o.exit_code.is_none());
        assert!(t.elapsed() < Duration::from_secs(5), "30 秒の sleep を待たずに戻る: {:?}", t.elapsed());
    }

    #[test]
    fn interrupt_flag_stops_exec_and_is_reported() {
        let f = Fake::new();
        let flag = Arc::new(AtomicBool::new(false));
        let ac = AppleContainer::new(&f.bin, flag.clone());
        let fl = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            fl.store(true, Ordering::SeqCst);
        });
        let t = Instant::now();
        let o = ac.exec("mrtrial-5", &["slow".into()], Duration::from_secs(20)).unwrap();
        assert!(o.exit_code.is_none() && !o.timed_out);
        assert!(ac.interrupted());
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        // 中断のあとでも、片付けの呼び出しは、中断されずに動く
        ac.stop_and_delete("mrtrial-5").unwrap();
        assert!(f.calls().iter().any(|c| c.starts_with("delete --force mrtrial-5")));
    }

    #[test]
    fn huge_output_does_not_deadlock_and_keeps_only_the_tail() {
        let f = Fake::new();
        let o = f.ac().exec("mrtrial-5", &["big".into()], Duration::from_secs(20)).unwrap();
        assert_eq!(o.exit_code, Some(0));
        assert!(o.stdout.len() <= KEEP_BYTES + 8 && o.stdout.trim_end().ends_with("xEND"), "{}", o.stdout.len());
    }

    #[test]
    fn stop_and_delete_only_touches_own_names() {
        let f = Fake::new();
        let ac = f.ac();
        for foreign in ["postgres", "mrtrial-", "mrtrial-1 --all", "other-mrtrial-1"] {
            assert!(ac.stop_and_delete(foreign).is_err(), "{foreign}");
        }
        assert!(f.calls().is_empty(), "他の名前では、何も呼ばない");
        ac.stop_and_delete("mrtrial-9").unwrap();
        assert_eq!(f.calls(), vec!["stop -t 2 mrtrial-9", "delete --force mrtrial-9"]);
    }

    #[test]
    fn delete_failure_is_ok_only_if_the_container_is_really_gone() {
        let f = Fake::new();
        f.flag("delete-fails");
        // 一覧に無い（もう無い）→ 成功
        f.set_list(&[]);
        assert!(f.ac().stop_and_delete("mrtrial-9").is_ok());
        // 一覧にまだある → エラー（消せていない）
        f.set_list(&["mrtrial-9"]);
        let e = f.ac().stop_and_delete("mrtrial-9").unwrap_err().to_string();
        assert!(e.contains("消せませんでした") && e.contains("boom"), "{e}");
    }

    #[test]
    fn the_internal_network_is_created_with_the_flag_and_label_and_attached_by_name() {
        let f = Fake::new();
        let ac = f.ac();
        ac.create_internal_network("mrtrial-5").unwrap();
        let sp = ContainerSpec { network: Some("mrtrial-5".into()), ..spec(5) };
        ac.create_and_start(&sp).unwrap();
        let calls = f.calls();
        assert_eq!(calls[0], "network create --internal --label mrtrial=1 mrtrial-5");
        assert_eq!(calls[1], "create --name mrtrial-5 --label mrtrial=1 --cpus 2 --memory 512M --network mrtrial-5 python:3.12-slim sleep infinity");
    }

    /// Apple Container 1.8.0 の `network inspect` の実際の出力（2026-12-16 実機）
    const INSPECT_1_8_0: &str = r#"[{"configuration":{"creationDate":"2026-12-16T07:29:03Z","labels":{"mrtrial":"1"},"mode":"hostOnly","name":"mrtrial-5","options":{},"plugin":"container-network-vmnet"},"id":"mrtrial-5","status":{"ipv4Gateway":"192.168.128.1","ipv4Subnet":"192.168.128.0/24","ipv6Subnet":"fd54:3346:33ac:74f3::/64"}}]"#;

    #[test]
    fn the_gateway_is_read_from_network_inspect_and_odd_answers_are_errors() {
        assert_eq!(parse_gateway(INSPECT_1_8_0).unwrap().to_string(), "192.168.128.1");
        for bad in ["", "[]", "{}", "not json", r#"[{"status":{}}]"#, r#"[{"status":{"ipv4Gateway":"nope"}}]"#,
            r#"[{"status":{"ipv4Gateway":"0.0.0.0"}}]"#, r#"[{"status":{"ipv4Gateway":"127.0.0.1"}}]"#] {
            assert!(parse_gateway(bad).is_err(), "{bad:?}");
        }
        let f = Fake::new();
        std::fs::write(f.dir.path().join("net-inspect.json"), INSPECT_1_8_0).unwrap();
        assert_eq!(f.ac().network_gateway("mrtrial-5").unwrap().to_string(), "192.168.128.1");
        assert_eq!(f.calls(), ["network inspect mrtrial-5"]);
        // 自分のネットワーク以外は、調べない
        assert!(f.ac().network_gateway("default").is_err());
        assert_eq!(f.calls().len(), 1);
        f.flag("netinspect-fails");
        assert!(f.ac().network_gateway("mrtrial-5").unwrap_err().to_string().contains("inspect broke"));
    }

    #[test]
    fn only_a_proxy_address_is_passed_to_exec_as_environment_and_only_when_there_is_a_proxy() {
        let f = Fake::new();
        let ac = f.ac();
        // 中継が無ければ、環境変数は 1 つも渡さない（作るときにも、渡さない）
        ac.create_and_start(&spec(5)).unwrap();
        ac.exec("mrtrial-5", &["pip".into(), "install".into(), "six".into()], Duration::from_secs(10)).unwrap();
        for c in f.calls() {
            assert!(!c.contains("--env"), "{c}");
        }
        ac.set_exec_proxy(Some("192.168.128.1:51234".parse().unwrap()));
        ac.exec("mrtrial-5", &["pip".into(), "install".into(), "six".into()], Duration::from_secs(10)).unwrap();
        let c = f.calls().last().unwrap().clone();
        for k in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
            assert!(c.contains(&format!("--env {}=http://192.168.128.1:51234", k)), "{k}: {c}");
        }
        assert_eq!(c.matches("--env").count(), 6, "中継の宛先 4 つと no_proxy 2 つだけ: {c}");
        assert!(c.starts_with("exec --env") && c.ends_with("-w /tmp mrtrial-5 pip install six"), "{c}");
        ac.start_background("mrtrial-5", &["python".into(), "-m".into(), "http.server".into()]).unwrap();
        assert!(f.calls().last().unwrap().contains("--env https_proxy=http://192.168.128.1:51234"));
        // 外すと、また渡さない
        ac.set_exec_proxy(None);
        ac.exec("mrtrial-5", &["ls".into()], Duration::from_secs(10)).unwrap();
        assert!(!f.calls().last().unwrap().contains("--env"));
        // 作るときには、環境変数を渡さない
        assert!(!f.calls()[0].contains("--env"));
    }

    #[test]
    fn network_calls_only_touch_own_names() {
        let f = Fake::new();
        let ac = f.ac();
        for foreign in ["default", "mrtrial-", "mrtrial-1 --all", "other-mrtrial-1", "mrtrial-x"] {
            assert!(ac.create_internal_network(foreign).is_err(), "{foreign}");
            assert!(ac.delete_network(foreign).is_err(), "{foreign}");
            let sp = ContainerSpec { network: Some(foreign.into()), ..spec(6) };
            assert!(ac.create_and_start(&sp).is_err(), "{foreign}");
        }
        assert!(f.calls().is_empty(), "他の名前では、何も呼ばない");
        ac.delete_network("mrtrial-9").unwrap();
        assert_eq!(f.calls(), vec!["network delete mrtrial-9"]);
    }

    #[test]
    fn network_delete_failure_is_ok_only_if_the_network_is_really_gone() {
        let f = Fake::new();
        f.flag("netdelete-fails");
        f.set_net_list(&[]);
        assert!(f.ac().delete_network("mrtrial-9").is_ok(), "もう無ければ、よい");
        f.set_net_list(&["mrtrial-9"]);
        let e = f.ac().delete_network("mrtrial-9").unwrap_err().to_string();
        assert!(e.contains("消せませんでした") && e.contains("net delete broke"), "{e}");
        // 一覧が読めないときは、消えたと言わない
        f.flag("netlist-fails");
        assert!(f.ac().delete_network("mrtrial-9").is_err());
    }

    #[test]
    fn network_create_failure_is_an_error_with_the_reason() {
        let f = Fake::new();
        f.flag("netcreate-fails");
        let e = f.ac().create_internal_network("mrtrial-4").unwrap_err().to_string();
        assert!(e.contains("net create broke"), "{e}");
    }

    #[test]
    fn list_owned_networks_returns_only_own_names() {
        let f = Fake::new();
        f.set_net_list(&["default", "mrtrial-3", "foo", "mrtrial-12", "mrtrial-x", "mrtrial-"]);
        assert_eq!(f.ac().list_owned_networks().unwrap(), vec!["mrtrial-3", "mrtrial-12"]);
        assert_eq!(f.calls()[0], "network list --quiet");
    }

    #[test]
    fn list_owned_returns_only_own_names() {
        let f = Fake::new();
        f.set_list(&["postgres", "mrtrial-3", "web", "mrtrial-12", "mrtrial-x", "mrtrial-"]);
        assert_eq!(f.ac().list_owned().unwrap(), vec!["mrtrial-3", "mrtrial-12"]);
        assert_eq!(f.calls()[0], "list --all --quiet");
    }

    #[test]
    fn image_present_maps_exit_code_and_errors_when_program_is_missing() {
        let f = Fake::new();
        assert!(!f.ac().image_present("python:3.12-slim").unwrap());
        f.flag("image-present");
        assert!(f.ac().image_present("python:3.12-slim").unwrap());
        assert_eq!(f.calls()[0], "image inspect python:3.12-slim");
        let missing = AppleContainer::new("/no/such/container", Arc::new(AtomicBool::new(false)));
        let e = missing.list_owned().unwrap_err().to_string();
        assert!(e.contains("起動できませんでした"), "{e}");
    }

    #[test]
    fn command_timeouts_are_reported_for_non_exec_calls() {
        let f = Fake::new();
        f.flag("list-slow"); // list が 30 秒かかる偽物。300ms の上限で、必ず時間切れになる
        let ac = f.ac().with_timeouts(Timeouts { list: Duration::from_millis(300), ..Timeouts::default() });
        let t = Instant::now();
        let e = ac.list_owned().unwrap_err().to_string();
        assert!(e.contains("時間切れになりました") && e.contains("list"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(5), "30 秒を待たない: {:?}", t.elapsed());
        // 速ければ、同じ上限でも通る（時間切れの判定が、常に起きるわけではない）
        let f2 = Fake::new();
        let ac2 = f2.ac().with_timeouts(Timeouts { list: Duration::from_secs(10), ..Timeouts::default() });
        assert!(ac2.list_owned().unwrap().is_empty());
    }

    #[test]
    fn cleanup_error_paths_never_report_a_leftover_container_as_deleted() {
        // list 自体が失敗: 「消せたか」を確かめられないので、成功にしない
        let f = Fake::new();
        f.flag("delete-fails");
        f.flag("list-fails");
        let e = f.ac().stop_and_delete("mrtrial-9").unwrap_err().to_string();
        assert!(e.contains("list") && e.contains("list broke"), "{e}");
        // stop が失敗しても、delete が成功すれば、成功（止める失敗は、消せたかに影響しない）
        let f2 = Fake::new();
        f2.flag("stop-fails");
        assert!(f2.ac().stop_and_delete("mrtrial-9").is_ok());
        let calls = f2.calls();
        assert_eq!(calls, vec!["stop -t 2 mrtrial-9", "delete --force mrtrial-9"], "stop が失敗しても、delete まで進む");
        // stop も delete も失敗し、一覧にも残っている: エラー
        let f3 = Fake::new();
        f3.flag("stop-fails");
        f3.flag("delete-fails");
        f3.set_list(&["mrtrial-9"]);
        assert!(f3.ac().stop_and_delete("mrtrial-9").is_err());
        // 流れの側: stop_and_delete がエラーなら、片付けは leftover と記録される
        use crate::trial::db::TryDb;
        use crate::trial::plan::{check_command, PlanEntry};
        use crate::trial::run::{execute, prepare, Limits};
        let f4 = Fake::new();
        f4.flag("delete-fails");
        f4.flag("list-fails");
        let db = TryDb::open_in_memory().unwrap();
        let sid = db.create_session("").unwrap();
        let (item, _) = db.add_item(sid, "https://github.com/o/r", "o/r").unwrap();
        let (status, reasons, notes, ecosystem, argv) = check_command("pip install tinyslug");
        let entry = PlanEntry { index: 0, method: "pip".into(), command: "pip install tinyslug".into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv };
        let p = prepare(item, None, &[entry], &[0]).unwrap();
        // 「list が壊れている」と、image_present も使えないので、呼び出し側の確認だけを通す
        let limits = Limits { cleanup_retry_wait: Duration::ZERO, ..Limits::default() };
        let r = execute(&db, &f4.ac(), &p, &limits, &|_: &str| Ok(true));
        let r = r.unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(r.cleanup, "leftover", "{:?}", r);
        assert!(r.summary().contains("残っている可能性"));
    }

    #[test]
    fn data_size_uses_du_and_is_none_when_unknown() {
        let d = TempWorkdir::new("mrtrial-test-du").unwrap();
        std::fs::write(d.path().join("a.bin"), vec![0u8; 200_000]).unwrap();
        let f = Fake::new();
        let ac = f.ac().with_data_dir(Some(d.path().to_path_buf()));
        assert!(ac.data_size_kb().unwrap() >= 100);
        assert!(f.ac().with_data_dir(Some(PathBuf::from("/no/such/dir/xyz"))).data_size_kb().is_none());
        assert!(f.ac().with_data_dir(None).data_size_kb().is_none());
    }

    /// 実機の確認（本物の `container`・手元の `python:3.12-slim`）: 実行ごとの `--internal` ネットワークで、外へ出られないこと。
    /// 終わったあと（成功・失敗・中断のどれでも）、コンテナとネットワークが残らないこと。LLM は呼ばない。
    /// 二重の鍵: `#[ignore]` と環境変数 `MRTRIAL_LIVE_CONTAINER=1`。
    /// 実行: `MRTRIAL_LIVE_CONTAINER=1 cargo test -p mrtrial live_run_leaves -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_run_leaves_no_network_or_container_and_cannot_reach_out() {
        use crate::trial::db::TryDb;
        use crate::trial::plan::{check_command, PlanEntry};
        use crate::trial::run::{execute, prepare, Limits};
        if std::env::var("MRTRIAL_LIVE_CONTAINER").as_deref() != Ok("1") {
            return;
        }
        let owned = |ac: &AppleContainer| (ac.list_owned().unwrap(), ac.list_owned_networks().unwrap());
        for (label, interrupt_after) in [("成功・失敗の終わり", None), ("途中で中断", Some(Duration::from_secs(4)))] {
            let flag = Arc::new(AtomicBool::new(false));
            let ac = AppleContainer::new("container", flag.clone());
            assert_eq!(owned(&ac), (vec![], vec![]), "{label}: 始める前に、残りが無いこと");
            let db = TryDb::open_in_memory().unwrap();
            let sess = db.create_session("").unwrap();
            let (item, _) = db.add_item(sess, "https://github.com/o/r", "o/r").unwrap();
            let (status, reasons, notes, ecosystem, argv) = check_command("pip install six");
            let entry = PlanEntry { index: 0, method: "pip".into(), command: "pip install six".into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv };
            let p = prepare(item, None, &[entry], &[0]).unwrap();
            if let Some(d) = interrupt_after {
                let f = flag.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(d);
                    f.store(true, Ordering::SeqCst);
                });
            }
            let r = execute(&db, &ac, &p, &Limits::default(), &|_: &str| Ok(true)).unwrap();
            println!("{label}: status={} cleanup={} executed={} error={:?}", r.status, r.cleanup, r.executed, r.error);
            assert_ne!(r.status, "ok", "{label}: 外へ出られないので、pip install は成功しない");
            assert_eq!(r.cleanup, "deleted", "{label}");
            assert_eq!(owned(&ac), (vec![], vec![]), "{label}: 終わったあと、自分のコンテナとネットワークが残らない");
            let cmds = db.list_run_commands(r.run_id.unwrap()).unwrap();
            if interrupt_after.is_none() {
                println!("  exit={:?} stderr_tail={:?}", cmds[0].exit_code, cmds[0].stderr_tail.chars().rev().take(200).collect::<String>().chars().rev().collect::<String>());
            }
        }
    }

    /// 実機の確認（本物の `container`・手元の `python:3.12-slim`）: `pip` ボタンを押した実行は、中継を通って `pip install` が通る。
    /// 押さない実行は、通らない。終わったあと、コンテナ・ネットワーク・中継が残らない。通信先は pypi.org と files.pythonhosted.org だけ。LLM は呼ばない。
    /// 二重の鍵: `#[ignore]` と環境変数 `MRTRIAL_LIVE_CONTAINER=1`。
    /// 実行: `MRTRIAL_LIVE_CONTAINER=1 cargo test -p mrtrial live_pressed_pip_button -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_pressed_pip_button_installs_through_the_proxy_and_an_unpressed_run_cannot() {
        use crate::trial::db::TryDb;
        use crate::trial::egress::Tool;
        use crate::trial::plan::{check_command, PlanEntry};
        use crate::trial::run::{execute, prepare, Limits};
        if std::env::var("MRTRIAL_LIVE_CONTAINER").as_deref() != Ok("1") {
            return;
        }
        let ac = AppleContainer::new("container", Arc::new(AtomicBool::new(false)));
        let owned = |ac: &AppleContainer| (ac.list_owned().unwrap(), ac.list_owned_networks().unwrap());
        assert_eq!(owned(&ac), (vec![], vec![]), "始める前に、残りが無いこと");
        let db = TryDb::open_in_memory().unwrap();
        let sess = db.create_session("").unwrap();
        let (item, _) = db.add_item(sess, "https://github.com/o/r", "o/r").unwrap();
        let (status, reasons, notes, ecosystem, argv) = check_command("pip install six");
        let entry = PlanEntry { index: 0, method: "pip".into(), command: "pip install six".into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv };
        for (label, tools, expect_ok) in [("押す", vec![Tool::Pip], true), ("押さない", vec![], false)] {
            let p = prepare(item, None, &[entry.clone()], &[0]).unwrap().with_egress(&tools);
            let r = execute(&db, &ac, &p, &Limits::default(), &|_: &str| Ok(true)).unwrap();
            let cmds = db.list_run_commands(r.run_id.unwrap()).unwrap();
            println!("{label}: status={} error={:?} 実行したコマンド数={}", r.status, r.error, cmds.len());
            assert!(!cmds.is_empty(), "{label}: コマンドが実行されていない: {:?}", r.error);
            println!("{label}: status={} cleanup={} exit={:?} stdout_tail={:?} stderr_tail={:?}", r.status, r.cleanup, cmds[0].exit_code, cmds[0].stdout_tail.chars().rev().take(120).collect::<String>().chars().rev().collect::<String>(), cmds[0].stderr_tail.chars().rev().take(160).collect::<String>().chars().rev().collect::<String>());
            assert_eq!(r.status == "ok", expect_ok, "{label}: {:?}", r.error);
            assert_eq!(r.cleanup, "deleted", "{label}");
            assert_eq!(owned(&ac), (vec![], vec![]), "{label}: 終わったあと、残らない");
            // 記録: 押した実行は、通した宛先が ALLOW で残る。押さない実行は、記録が無い
            let rec = db.run_egress(r.run_id.unwrap()).unwrap();
            println!("{label}: egress={:?}", rec);
            if expect_ok {
                let rec = rec.expect("押した実行には、記録がある");
                assert_eq!(rec.tools, ["pip"]);
                assert!(rec.entries.iter().any(|e| e.verdict == "allow" && e.host == "pypi.org" && e.count >= 1), "{:?}", rec.entries);
                assert!(rec.entries.iter().any(|e| e.verdict == "allow" && e.host == "files.pythonhosted.org"), "{:?}", rec.entries);
                assert!(rec.entries.iter().all(|e| e.verdict == "allow"), "拒否は無いはず: {:?}", rec.entries);
            } else {
                assert!(rec.is_none());
            }
        }
    }

    /// タスク 13: 実機で、全体を確かめる（本物の `container`・手元のイメージ・**実際に外へつなぐ**。通信先は、指定した道具の宛先だけで、
    /// どれも小さいもの: pypi.org の six・registry.npmjs.org の left-pad・PyPI の ruff・github.com の octocat/Hello-World）。LLM は呼ばない。
    /// 二重の鍵: `#[ignore]` と環境変数 `MRTRIAL_LIVE_CONTAINER=1`。
    /// 実行: `MRTRIAL_LIVE_CONTAINER=1 cargo test -p mrtrial live_whole_egress_flow -- --ignored --nocapture --test-threads=1`
    /// 各場面は、成否の判定と、終わったあとにコンテナ・ネットワークが残らないことを確かめ、結果を 1 行ずつ出す。
    #[test]
    #[ignore]
    fn live_whole_egress_flow() {
        use crate::trial::db::TryDb;
        use crate::trial::egress::Tool;
        use crate::trial::plan::{check_command, PlanEntry};
        use crate::trial::run::{execute, prepare, Limits, Prepared};
        if std::env::var("MRTRIAL_LIVE_CONTAINER").as_deref() != Ok("1") {
            return;
        }
        let interrupt = Arc::new(AtomicBool::new(false));
        let ac = AppleContainer::new("container", interrupt.clone());
        let owned = |ac: &AppleContainer| (ac.list_owned().unwrap(), ac.list_owned_networks().unwrap());
        assert_eq!(owned(&ac), (vec![], vec![]), "始める前に、残りが無いこと");
        let db = TryDb::open_in_memory().unwrap();
        let sess = db.create_session("").unwrap();
        let (item, _) = db.add_item(sess, "https://github.com/o/r", "o/r").unwrap();
        let entry = |cmd: &str| {
            let (status, reasons, notes, ecosystem, argv) = check_command(cmd);
            PlanEntry { index: 0, method: "x".into(), command: cmd.into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv }
        };
        // 入れ方は本物の判定を通し、そのあとのコマンドだけ差し替える（確かめたいのは、道具が環境変数の中継に従うか）
        let with_commands = |mut p: Prepared, cmds: Vec<Vec<&str>>| {
            p.commands = cmds.iter().map(|c| c.iter().map(|s| s.to_string()).collect()).collect();
            p.displays = cmds.iter().map(|c| c.join(" ")).collect();
            p.cautions = cmds.iter().map(|_| vec![]).collect();
            p.hash = p.expected_hash();
            p
        };
        let failures: std::cell::RefCell<Vec<String>> = Default::default();
        let run = |label: &str, p: Prepared, tools: &[Tool], limits: &Limits| {
            let p = p.with_egress(tools);
            let r = execute(&db, &ac, &p, limits, &|_: &str| Ok(true)).unwrap();
            let id = r.run_id.unwrap();
            let cmds = db.list_run_commands(id).unwrap();
            let rec = db.run_egress(id).unwrap();
            let left = owned(&ac);
            let exits: Vec<Option<i32>> = cmds.iter().map(|c| c.exit_code).collect();
            let hosts: Vec<String> = rec.as_ref().map(|r| r.entries.iter().map(|e| format!("{}:{}{}×{}", e.verdict, e.host, if e.port != 443 { format!(":{}", e.port) } else { String::new() }, e.count)).collect()).unwrap_or_default();
            println!("[{label}] status={} cleanup={} exits={exits:?} 記録={hosts:?} 残り={left:?}", r.status, r.cleanup);
            if let Some(c) = cmds.last() {
                let tail = |s: &str| s.chars().rev().take(200).collect::<String>().chars().rev().collect::<String>().replace('\n', " | ");
                println!("[{label}]   最後のコマンドの出力の末尾: stdout={:?} stderr={:?}", tail(&c.stdout_tail), tail(&c.stderr_tail));
            }
            if left != (vec![], vec![]) || r.cleanup != "deleted" {
                failures.borrow_mut().push(format!("{label}: 後片付けに問題 cleanup={} 残り={left:?}", r.cleanup));
            }
            (r, cmds, rec, id)
        };
        let lim = Limits::default();
        let allowed = |rec: &Option<crate::trial::db::EgressRecord>, host: &str| rec.as_ref().is_some_and(|r| r.entries.iter().any(|e| e.verdict == "allow" && e.host == host));
        let check = |label: &str, ok: bool, why: String| {
            println!("  {} {label}: {why}", if ok { "✓" } else { "✗" });
            if !ok { failures.borrow_mut().push(format!("{label}: {why}")); }
        };

        // A. npm: 押すと通る・押さないと通らない
        let npm = || prepare(item, None, &[entry("npm install left-pad")], &[0]).unwrap();
        let (r, _, rec, _) = run("A1 npm 押す", npm(), &[Tool::Npm], &lim);
        check("A1 npm を押すと入る", r.status == "ok" && allowed(&rec, "registry.npmjs.org"), format!("status={} error={:?}", r.status, r.error));
        let (r, _, rec, _) = run("A2 npm 押さない", npm(), &[], &lim);
        check("A2 押さないと入らず、記録も無い", r.status != "ok" && rec.is_none(), format!("status={}", r.status));

        // B. uvx
        let (r, _, rec, _) = run("B uvx 押す", prepare(item, None, &[entry("uvx ruff --version")], &[0]).unwrap(), &[Tool::Uvx], &lim);
        check("B uvx を押すと動く", r.status == "ok" && allowed(&rec, "pypi.org"), format!("status={} error={:?}", r.status, r.error));

        // C. git clone（https）: docker の build が先頭に足す clone（コンテナの中の git が、環境変数の中継に従うか）
        let docker = || prepare(item, None, &[entry("docker build .")], &[0]).unwrap().with_repo_clone("octocat/Hello-World");
        let (_, cmds, rec, _) = run("C1 git clone GitHub 押す", docker(), &[Tool::GitHub], &lim);
        check("C1 clone が通る", cmds.first().is_some_and(|c| c.exit_code == Some(0)) && allowed(&rec, "github.com"), format!("exits={:?}", cmds.iter().map(|c| c.exit_code).collect::<Vec<_>>()));
        let (_, cmds, _, _) = run("C2 git clone 押さない", docker(), &[], &lim);
        check("C2 押さないと clone できない", cmds.first().is_some_and(|c| c.exit_code != Some(0)), format!("exits={:?}", cmds.iter().map(|c| c.exit_code).collect::<Vec<_>>()));

        // D. GitHub のアーカイブ（codeload）
        let py = || prepare(item, None, &[entry("pip install six")], &[0]).unwrap();
        let fetch = |url: &str| format!("import urllib.request as u; d=u.urlopen('{url}',timeout=30).read(); print('bytes', len(d))");
        let code_d = fetch("https://codeload.github.com/octocat/Hello-World/tar.gz/refs/heads/master");
        let (r, _, rec, _) = run("D archive GitHub 押す", with_commands(py(), vec![vec!["python", "-c", code_d.as_str()]]), &[Tool::GitHub], &lim);
        check("D アーカイブが取れる", r.status == "ok" && allowed(&rec, "codeload.github.com"), format!("status={} error={:?}", r.status, r.error));

        // E. 拒否が出る実行: pip だけ押して、npm の宛先へつなぐ → 拒否が記録され、次に押すボタンの案内に npm が出る
        let code_e = fetch("https://registry.npmjs.org/left-pad");
        let (r, _, rec, id) = run("E 拒否が出る", with_commands(py(), vec![vec!["python", "-c", code_e.as_str()]]), &[Tool::Pip], &lim);
        let denied = rec.as_ref().is_some_and(|r| r.entries.iter().any(|e| e.verdict == "deny" && e.host == "registry.npmjs.org"));
        let view = crate::trial::cli::egress_view(&db, id).unwrap();
        check("E 失敗し、拒否が記録される", r.status != "ok" && denied, format!("status={}", r.status));
        check("E 次に押すボタンの案内に npm が出る", view.as_ref().is_some_and(|v| v.suggest.contains(&Tool::Npm)), format!("suggest={:?}", view.as_ref().map(|v| v.suggest.clone())));

        // F. 見本の実行: インストールの間だけ開け、動かす間は閉じる（動かす段で PyPI へつなごうとして、届かない）
        let root = std::env::temp_dir().join(format!("mrtrial-live-sample-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let plan = crate::trial::sample::SamplePlan {
            install_index: 0, kind: crate::trial::sample::InputKind::Text,
            argv: ["python", "-c", "import urllib.request as u; u.urlopen('https://pypi.org/simple/six/',timeout=15); print('reached')"].iter().map(|s| s.to_string()).collect(),
            help: vec!["python".into(), "--version".into()], dist: Some("six".into()),
        };
        let (r, cmds, rec, _) = run("F 見本 pip 押す", py().with_sample(&plan, root.clone()), &[Tool::Pip], &lim);
        let last = cmds.last().map(|c| c.exit_code);
        check("F インストールは通り、動かす段では PyPI に届かない", cmds.first().is_some_and(|c| c.exit_code == Some(0)) && last != Some(Some(0)) && allowed(&rec, "pypi.org"), format!("status={} exits={:?}", r.status, cmds.iter().map(|c| c.exit_code).collect::<Vec<_>>()));
        let (_, cmds, _, _) = run("F2 見本 押さない", py().with_sample(&plan, root.clone()), &[], &lim);
        check("F2 押さないと、インストールの段で失敗する", cmds.first().is_some_and(|c| c.exit_code != Some(0)), format!("exits={:?}", cmds.iter().map(|c| c.exit_code).collect::<Vec<_>>()));
        let _ = std::fs::remove_dir_all(&root);

        // H. docker pull: レジストリを開けるボタンは無い。全部押しても、VM の中の dockerd は、イメージを取れない
        let (r, cmds, _, _) = run("H docker pull 全部押す", prepare(item, None, &[entry("docker pull alpine:3")], &[0]).unwrap(), &[Tool::Uvx, Tool::Pip, Tool::Npm, Tool::GitHub], &lim);
        check("H 押しても取得は閉じられる", r.status != "ok" && cmds.first().is_some_and(|c| c.exit_code != Some(0)), format!("status={} exits={:?}", r.status, cmds.iter().map(|c| c.exit_code).collect::<Vec<_>>()));

        // G. 中断: 実行中に止める → 中断として終わり、コンテナもネットワークも残らない
        let flag = interrupt.clone();
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_secs(8)); flag.store(true, std::sync::atomic::Ordering::SeqCst); });
        let (r, _, _, _) = run("G 中断", with_commands(py(), vec![vec!["python", "-c", "import time; time.sleep(120)"]]), &[Tool::Pip], &lim);
        t.join().unwrap();
        check("G 中断として終わる", r.status == "aborted", format!("status={}", r.status));

        assert_eq!(owned(&ac), (vec![], vec![]), "最後に、残りが無いこと");
        assert!(failures.borrow().is_empty(), "実機の確認で、期待と違うもの:\n{}", failures.borrow().join("\n"));
    }

    /// 実機（タスク 13 の残り）: (I) 動かす段に本当に `uvx` のコマンドがある見本の実行は、動かす間も PyPI だけ開いたまま・npm は閉じる。
    /// (J) サーバー型に `pip` を指定した実行は、準備の段にもサーバーの起動にも中継が効く。実際に外へつなぐ（pypi.org・files.pythonhosted.org・
    /// 拒否される registry.npmjs.org の試み）。LLM は呼ばない。二重の鍵: `#[ignore]` と `MRTRIAL_LIVE_CONTAINER=1`。
    /// 実行: `MRTRIAL_LIVE_CONTAINER=1 cargo test -p mrtrial live_uvx_run_phase_and_serve -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore]
    fn live_uvx_run_phase_and_serve_with_allow() {
        use crate::trial::db::TryDb;
        use crate::trial::egress::Tool;
        use crate::trial::plan::{check_command, PlanEntry};
        use crate::trial::run::{execute, execute_with, prepare, Limits, Prepared, ServeHooks, ServeOpts, StopReason};
        if std::env::var("MRTRIAL_LIVE_CONTAINER").as_deref() != Ok("1") {
            return;
        }
        let ac = AppleContainer::new("container", Arc::new(AtomicBool::new(false)));
        let owned = |ac: &AppleContainer| (ac.list_owned().unwrap(), ac.list_owned_networks().unwrap());
        assert_eq!(owned(&ac), (vec![], vec![]), "始める前に、残りが無いこと");
        let db = TryDb::open_in_memory().unwrap();
        let sess = db.create_session("").unwrap();
        let (item, _) = db.add_item(sess, "https://github.com/o/r", "o/r").unwrap();
        let entry = |cmd: &str| {
            let (status, reasons, notes, ecosystem, argv) = check_command(cmd);
            PlanEntry { index: 0, method: "x".into(), command: cmd.into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv }
        };
        let to_cmds = |cmds: Vec<Vec<&str>>| -> Vec<Vec<String>> { cmds.iter().map(|c| c.iter().map(|s| s.to_string()).collect()).collect() };
        let set = |mut p: Prepared, cmds: Vec<Vec<&str>>| {
            p.commands = to_cmds(cmds.clone());
            p.displays = cmds.iter().map(|c| c.join(" ")).collect();
            p.cautions = cmds.iter().map(|_| vec![]).collect();
            p
        };
        let mut problems: Vec<String> = vec![];

        // I. 入れる段: uvx で ruff（PyPI から取る）。確認（失敗しても進む）: npm へつなぐ試み。使用例: キャッシュなしの uvx（動かす段で、PyPI から取り直す）
        let npm_try = "import urllib.request as u; u.urlopen('https://registry.npmjs.org/left-pad',timeout=15); print('npm reached')";
        let root = std::env::temp_dir().join(format!("mrtrial-live-uvx-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let plan = crate::trial::sample::SamplePlan {
            install_index: 0, kind: crate::trial::sample::InputKind::Text,
            argv: ["uvx", "--no-cache", "ruff", "--version"].iter().map(|s| s.to_string()).collect(),
            help: ["python", "-c", npm_try].iter().map(|s| s.to_string()).collect(), dist: None,
        };
        let p = prepare(item, None, &[entry("uvx ruff --version")], &[0]).unwrap().with_sample(&plan, root.clone()).with_egress(&[Tool::Uvx, Tool::Npm]);
        println!("[I] 動かす段に uvx のコマンドがある: {}", p.keeps_pypi_in_run_phase());
        if !p.keeps_pypi_in_run_phase() { problems.push("I: 判定が false".into()); }
        let r = execute(&db, &ac, &p, &Limits::default(), &|_: &str| Ok(true)).unwrap();
        let cmds = db.list_run_commands(r.run_id.unwrap()).unwrap();
        let rec = db.run_egress(r.run_id.unwrap()).unwrap();
        let exits: Vec<Option<i32>> = cmds.iter().map(|c| c.exit_code).collect();
        let hosts: Vec<String> = rec.as_ref().map(|r| r.entries.iter().map(|e| format!("{}:{}×{}", e.verdict, e.host, e.count)).collect()).unwrap_or_default();
        println!("[I] status={} cleanup={} exits={exits:?} 記録={hosts:?} 残り={:?}", r.status, r.cleanup, owned(&ac));
        println!("[I]   使用例の出力: stdout={:?} stderr={:?}", cmds.last().map(|c| c.stdout_tail.clone()), cmds.last().map(|c| c.stderr_tail.chars().rev().take(160).collect::<String>().chars().rev().collect::<String>()));
        let pypi_n = rec.as_ref().map(|r| r.entries.iter().filter(|e| e.verdict == "allow" && e.host == "pypi.org").map(|e| e.count).sum::<i64>()).unwrap_or(0);
        let ok = exits.len() == 3 && exits[0] == Some(0) && exits[1] != Some(0) && exits[2] == Some(0)
            && rec.as_ref().is_some_and(|r| r.entries.iter().any(|e| e.verdict == "deny" && e.host == "registry.npmjs.org"))
            && pypi_n >= 2;
        println!("  {} I 動かす段: 使用例（uvx・キャッシュなし）は PyPI から取れて成功・npm への試みは拒否・PyPI は入れる段と動かす段の両方で許可（pypi.org の許可 {pypi_n} 回）", if ok { "✓" } else { "✗" });
        if !ok { problems.push(format!("I: exits={exits:?} 記録={hosts:?}")); }
        if r.cleanup != "deleted" || owned(&ac) != (vec![], vec![]) { problems.push("I: 後片付け".into()); }
        let _ = std::fs::remove_dir_all(&root);

        // J. サーバー型 + pip: 準備の段（pip install six）と、サーバーの起動（起動時に、環境変数の中継で PyPI を取ってから待ち受ける）
        let server_code = "import os,urllib.request,http.server; print('PROXY', os.environ.get('https_proxy')); urllib.request.urlopen('https://pypi.org/simple/six/',timeout=30); print('FETCHED'); http.server.test(HandlerClass=http.server.SimpleHTTPRequestHandler, port=8000, bind='0.0.0.0')";
        let host_port = { let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().port() };
        let p = set(prepare(item, None, &[entry("pip install six")], &[0]).unwrap(), vec![vec!["pip", "install", "six"], vec!["python", "-u", "-c", server_code]])
            .with_serve(ServeOpts { host_port, container_port: 8000 }, &[]).unwrap().with_egress(&[Tool::Pip]);
        let probe = |port: u16| std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), std::time::Duration::from_millis(500)).is_ok();
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: std::time::Duration| StopReason::User;
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &ac, &p, &Limits::default(), &|_: &str| Ok(true), Some(&hooks)).unwrap();
        let run = db.get_run(r.run_id.unwrap()).unwrap().unwrap();
        let rec = db.run_egress(r.run_id.unwrap()).unwrap();
        let hosts: Vec<String> = rec.as_ref().map(|r| r.entries.iter().map(|e| format!("{}:{}×{}", e.verdict, e.host, e.count)).collect()).unwrap_or_default();
        println!("[J] status={} cleanup={} 記録={hosts:?} 残り={:?} stop={:?}", r.status, r.cleanup, owned(&ac), run.stop_reason);
        println!("[J]   サーバーのログ: {:?}", run.server_log_tail);
        let log = run.server_log_tail.clone().unwrap_or_default();
        let pypi_n = rec.as_ref().map(|r| r.entries.iter().filter(|e| e.verdict == "allow" && e.host == "pypi.org").map(|e| e.count).sum::<i64>()).unwrap_or(0);
        let ok = r.status == "ok" && log.contains("PROXY http://") && log.contains("FETCHED") && pypi_n >= 2;
        println!("  {} J サーバー型 + pip: 準備の段とサーバーの起動の両方で中継が効き、サーバーが起動した（pypi.org の許可 {pypi_n} 回）", if ok { "✓" } else { "✗" });
        if !ok { problems.push(format!("J: status={} error={:?} 記録={hosts:?}", r.status, r.error)); }
        if r.cleanup != "deleted" || owned(&ac) != (vec![], vec![]) { problems.push("J: 後片付け".into()); }

        assert_eq!(owned(&ac), (vec![], vec![]), "最後に、残りが無いこと");
        assert!(problems.is_empty(), "実機の確認で、期待と違うもの:\n{}", problems.join("\n"));
    }

    #[test]
    fn full_flow_through_execute_with_the_fake_container_command() {
        use crate::trial::db::TryDb;
        use crate::trial::plan::check_command;
        use crate::trial::run::{execute, prepare, Limits};
        let f = Fake::new();
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        let (status, reasons, notes, ecosystem, argv) = check_command("pip install tinyslug");
        let entry = crate::trial::plan::PlanEntry {
            index: 0, method: "pip".into(), command: "pip install tinyslug".into(), source: "README.md".into(),
            status, reasons, notes, ecosystem, argv,
        };
        let p = prepare(item, None, &[entry], &[0]).unwrap();
        let ac = f.ac();
        let r = execute(&db, &ac, &p, &Limits::default(), &|_: &str| Ok(true)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.executed), ("ok", "deleted", 1), "{:?}", r);
        let name = format!("mrtrial-{}", r.run_id.unwrap());
        let calls = f.calls();
        assert!(calls[0] == "image inspect python:3.12-slim");
        assert!(calls.iter().any(|c| c == &format!("exec -w /tmp {} pip install tinyslug", name)));
        // 順序: ネットワークを作る → コンテナを作る … コンテナを消す → ネットワークを消す → 両方の一覧で、残っていないことを確かめる
        let pos = |needle: &str| calls.iter().position(|c| c == needle).unwrap_or_else(|| panic!("{needle} が無い: {calls:?}"));
        assert_eq!(pos(&format!("network create --internal --label mrtrial=1 {name}")), 1, "{calls:?}");
        assert!(pos(&format!("network create --internal --label mrtrial=1 {name}")) < pos(&format!("start {name}")));
        assert!(calls.iter().any(|c| c.starts_with("create --name") && c.contains(&format!("--network {name} "))), "{calls:?}");
        assert!(pos(&format!("delete --force {name}")) < pos(&format!("network delete {name}")), "コンテナを消してから、ネットワークを消す");
        assert_eq!(&calls[calls.len() - 2..], ["list --all --quiet", "network list --quiet"], "最後に、残っていないことを両方の一覧で確かめる");
        let cmds = db.list_run_commands(r.run_id.unwrap()).unwrap();
        assert!(cmds[0].stdout_tail.contains("ran: pip install tinyslug"));
    }
}
