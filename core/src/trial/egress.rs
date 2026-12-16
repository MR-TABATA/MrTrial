//! 外向きの通信の、Mac 側の中継（プロキシ）。設計: Spec/MrTrial/network-egress/（design.md の「決めたこと」）。
//!
//! 試すコンテナは `--internal` のネットワークに置き、外へ出る道は、この中継だけにする。
//! - 待ち受けは、指定したアドレスの、**実行ごとに OS が選ぶ空きのポート**。`0.0.0.0` は、作る時点で拒否する
//! - 通すのは、許可リストにある名前（小文字にして完全一致）への `CONNECT` だけ。HTTP の GET などは通さない
//! - `CONNECT` の宛先ポートは 443 だけ（許可したホストでも、別のポートへのトンネルは通さない）
//! - 実際の接続では、名前の解決結果がループバック・リンクローカルなどなら、接続しない（Mac 自身のサービスへの抜け道を作らない）
//! - 通した（ALLOW）・拒否した（DENY）を、すべて記録する。中継が見るのはホスト名とポートだけで、通信の中身は見ない
//! - 止めると（`stop` か Drop）、待ち受けも、通している最中のトンネルも終わる

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// `CONNECT` で通す宛先のポート
pub const ALLOWED_PORT: u16 = 443;
/// リクエストの先頭（ヘッダーまで）の上限
const MAX_HEAD: usize = 8 * 1024;
/// 同時に通す接続の上限（超えたものは、記録せずに閉じる）
const MAX_CONNS: usize = 64;
/// 拒否した宛先の、種類（同じ宛先・ポート・理由は 1 件にまとめて、件数で数える）の上限。超えた新しい拒否は、数だけ数える。
/// 許可した宛先は、許可リストの大きさで頭打ちなので、上限をかけない（拒否で枠を埋められても、許可の記録は必ず残る）
const MAX_DENY_KEYS: usize = 1000;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 通している最中の、読みの待ち（止める合図を、この間隔で見る）
const POLL: Duration = Duration::from_millis(200);
/// 何も流れない時間の上限（超えたら、トンネルを閉じる）
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny,
}

/// 1 件の記録。同じ（結果・宛先・ポート・理由）は 1 件にまとめ、`count` で数える。`host` は、表示のために制御文字を除き、長さを切ってある
#[derive(Debug, Clone)]
pub struct Entry {
    /// 初めて出た時刻
    pub at: DateTime<Utc>,
    /// 最後に出た時刻
    pub last_at: DateTime<Utc>,
    /// 同じものが出た回数
    pub count: u64,
    pub verdict: Verdict,
    pub host: String,
    /// 分からないときは 0
    pub port: u16,
    pub reason: Option<String>,
}

/// 宛先へつなぐ手段。本物は `real_connector`、テストでは差し替える
pub type Connector = Arc<dyn Fn(&str, u16) -> io::Result<TcpStream> + Send + Sync>;

/// 接続してはいけないアドレス（ループバック・未指定・リンクローカル・マルチキャスト。IPv4 を写した IPv6 も同じ扱い）
pub fn forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified() || v4.is_link_local() || v4.is_multicast(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return forbidden_ip(IpAddr::V4(v4));
            }
            v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// 本物の接続: 名前を解決し、禁止のアドレスを除いて、順につなぐ
pub fn real_connector() -> Connector {
    Arc::new(|host: &str, port: u16| {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "no usable address");
        for a in (host, port).to_socket_addrs()? {
            if forbidden_ip(a.ip()) {
                last = io::Error::new(io::ErrorKind::PermissionDenied, "forbidden address");
                continue;
            }
            match TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
                Ok(s) => return Ok(s),
                Err(e) => last = e,
            }
        }
        Err(last)
    })
}

struct Log {
    entries: Vec<Entry>,
    /// 上限を超えて、記録できなかった新しい拒否の数
    dropped: usize,
}

struct Shared {
    /// 許可する名前。実行の途中で入れ替えられる（`set_allow`）
    allow: Mutex<HashSet<String>>,
    /// 許可リストを入れ替えるたびに増える。それより前に開いたトンネルは、閉じる
    epoch: AtomicUsize,
    connector: Connector,
    log: Mutex<Log>,
    stop: AtomicBool,
    active: AtomicUsize,
    /// 両方向とも、これだけ何も流れなかったら、トンネルを閉じる
    idle_timeout: Duration,
}

impl Shared {
    fn record(&self, verdict: Verdict, host: &str, port: u16, reason: Option<String>) {
        let host: String = host.chars().filter(|c| !c.is_control()).take(253).collect();
        let now = Utc::now();
        let mut l = self.log.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = l.entries.iter_mut().find(|e| e.verdict == verdict && e.host == host && e.port == port && e.reason == reason) {
            e.count += 1;
            e.last_at = now;
            return;
        }
        // 拒否の種類だけに上限をかける。許可は、許可リストの大きさで頭打ちなので、必ず残す
        if verdict == Verdict::Deny && l.entries.iter().filter(|e| e.verdict == Verdict::Deny).count() >= MAX_DENY_KEYS {
            l.dropped += 1;
            return;
        }
        l.entries.push(Entry { at: now, last_at: now, count: 1, verdict, host, port, reason });
    }
}

pub struct EgressProxy {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for EgressProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EgressProxy").field("addr", &self.addr).finish()
    }
}

/// 許可する名前の一覧を、検証して集める（空でもよい）
fn allow_set(allow: &[&str]) -> Result<HashSet<String>> {
    let mut set = HashSet::new();
    for h in allow {
        let h = h.trim().to_ascii_lowercase();
        if !valid_allow_entry(&h) {
            bail!("{}", crate::tf!("許可するホストの名前が不正です（ワイルドカードは使えません）: {}", "Invalid host name in the allow list (wildcards are not supported): {}", h));
        }
        set.insert(h);
    }
    Ok(set)
}

fn valid_allow_entry(h: &str) -> bool {
    !h.is_empty() && h.len() <= 253 && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

impl EgressProxy {
    /// 本物の接続で起動する。`bind` は、試すコンテナのネットワークのゲートウェイのアドレス
    pub fn start(bind: IpAddr, allow: &[&str]) -> Result<Self> {
        Self::start_with(bind, allow, real_connector())
    }

    pub fn start_with(bind: IpAddr, allow: &[&str], connector: Connector) -> Result<Self> {
        Self::start_inner(bind, allow, connector, IDLE_TIMEOUT)
    }

    fn start_inner(bind: IpAddr, allow: &[&str], connector: Connector, idle_timeout: Duration) -> Result<Self> {
        if bind.is_unspecified() {
            bail!("{}", crate::tr!("プロキシは、すべてのアドレス（0.0.0.0）では待ち受けません", "The proxy does not listen on all addresses (0.0.0.0)"));
        }
        let set = allow_set(allow)?;
        let listener = TcpListener::bind(SocketAddr::new(bind, 0))
            .with_context(|| crate::tf!("プロキシの待ち受けを始められませんでした: {}", "Could not start the proxy listener on {}", bind))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            allow: Mutex::new(set),
            epoch: AtomicUsize::new(0),
            connector,
            log: Mutex::new(Log { entries: Vec::new(), dropped: 0 }),
            stop: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            idle_timeout,
        });
        let sh = shared.clone();
        let accept = thread::spawn(move || accept_loop(listener, sh));
        Ok(EgressProxy { addr, shared, accept: Some(accept) })
    }

    /// 待ち受けているアドレスとポート（コンテナへ渡すプロキシの宛先）
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 記録のすべて（古い順）
    pub fn entries(&self) -> Vec<Entry> {
        self.shared.log.lock().unwrap_or_else(|e| e.into_inner()).entries.clone()
    }

    /// 上限を超えて、記録できなかった新しい拒否の数（許可は、必ず記録する）
    pub fn dropped(&self) -> usize {
        self.shared.log.lock().unwrap_or_else(|e| e.into_inner()).dropped
    }

    /// 拒否したホスト（重複なし・初めて出た順）。実行の後の「拒否したホスト」の一覧に使う
    pub fn denied_hosts(&self) -> Vec<String> {
        self.hosts(Verdict::Deny)
    }

    /// 許可リストを入れ替える（空にすると、何も通さない）。**すでに開いているトンネルも、すべて切る**
    /// （インストールの段で開いたまま残った通信を、動かす段で使わせないため）。不正な名前があれば、何も変えない
    pub fn set_allow(&self, allow: &[&str]) -> Result<()> {
        let set = allow_set(allow)?;
        *self.shared.allow.lock().unwrap_or_else(|e| e.into_inner()) = set;
        // 先に一覧を入れ替えてから、世代を進める（`handle` は、世代を先に読んでから、一覧を調べる）
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    pub fn allowed_hosts(&self) -> Vec<String> {
        self.hosts(Verdict::Allow)
    }

    fn hosts(&self, v: Verdict) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for e in self.entries() {
            if e.verdict == v && seen.insert(e.host.clone()) {
                out.push(e.host);
            }
        }
        out
    }

    /// 止める。待ち受けを閉じ、通している最中のトンネルも終わらせる。何度呼んでもよい
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(listener: TcpListener, sh: Arc<Shared>) {
    while !sh.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if sh.active.load(Ordering::SeqCst) >= MAX_CONNS {
                    drop(stream);
                    continue;
                }
                let _ = stream.set_nonblocking(false);
                sh.active.fetch_add(1, Ordering::SeqCst);
                let sh2 = sh.clone();
                thread::spawn(move || {
                    let _guard = ActiveGuard(sh2.clone());
                    handle(stream, &sh2);
                });
            }
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

struct ActiveGuard(Arc<Shared>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

enum HeadError {
    TooLarge,
    Bad,
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

/// リクエストの先頭（空行まで）と、その後ろにすでに届いていた分を返す
fn read_head(s: &mut TcpStream) -> std::result::Result<(String, Vec<u8>), HeadError> {
    let mut buf: Vec<u8> = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = find_head_end(&buf) {
            return Ok((String::from_utf8_lossy(&buf[..end]).into_owned(), buf[end..].to_vec()));
        }
        if buf.len() > MAX_HEAD {
            return Err(HeadError::TooLarge);
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(HeadError::Bad),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn respond(s: &mut TcpStream, code: u16, text: &str) {
    let _ = write!(s, "HTTP/1.1 {} {}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n", code, text);
    let _ = s.flush();
}

/// `host:port`。ホストは小文字にするだけで、ほかは変えない（許可の照合に、そのまま使う）
fn split_host_port(target: &str) -> Option<(String, u16)> {
    let (h, p) = target.rsplit_once(':')?;
    let port = p.parse::<u16>().ok()?;
    if h.is_empty() {
        return None;
    }
    Some((h.to_ascii_lowercase(), port))
}

/// 絶対 URI から、記録のためにホストを取り出す（`http://user@host:80/path` → `host`）
fn host_of_uri(target: &str) -> String {
    let rest = target.split_once("://").map(|(_, r)| r).unwrap_or(target);
    let auth = rest.split('/').next().unwrap_or("");
    let auth = auth.rsplit('@').next().unwrap_or("");
    let host = auth.rsplit_once(':').map(|(h, _)| h).unwrap_or(auth);
    if host.is_empty() {
        "-".to_string()
    } else {
        host.to_ascii_lowercase()
    }
}

fn handle(mut client: TcpStream, sh: &Arc<Shared>) {
    // 世代を、許可リストを調べる前に読む（読んだあとに入れ替わったら、トンネルは、閉じられる）
    let epoch = sh.epoch.load(Ordering::SeqCst);
    let _ = client.set_read_timeout(Some(HEAD_TIMEOUT));
    let _ = client.set_write_timeout(Some(WRITE_TIMEOUT));
    let (head, rest) = match read_head(&mut client) {
        Ok(x) => x,
        Err(HeadError::TooLarge) => return respond(&mut client, 431, "Request Header Fields Too Large"),
        Err(HeadError::Bad) => return respond(&mut client, 400, "Bad Request"),
    };
    let line = head.lines().next().unwrap_or("");
    let mut it = line.split_whitespace();
    let (method, target) = match (it.next(), it.next()) {
        (Some(m), Some(t)) => (m, t),
        _ => return respond(&mut client, 400, "Bad Request"),
    };
    if !method.eq_ignore_ascii_case("CONNECT") {
        sh.record(Verdict::Deny, &host_of_uri(target), 0, Some(crate::tr!("CONNECT 以外は通さない", "only CONNECT is allowed").to_string()));
        return respond(&mut client, 405, "Method Not Allowed");
    }
    let (host, port) = match split_host_port(target) {
        Some(x) => x,
        None => {
            sh.record(Verdict::Deny, target, 0, Some(crate::tr!("宛先を読めない", "unreadable target").to_string()));
            return respond(&mut client, 400, "Bad Request");
        }
    };
    if !sh.allow.lock().unwrap_or_else(|e| e.into_inner()).contains(&host) {
        sh.record(Verdict::Deny, &host, port, Some(crate::tr!("許可リストにない", "not in the allow list").to_string()));
        return respond(&mut client, 403, "Forbidden");
    }
    if port != ALLOWED_PORT {
        sh.record(Verdict::Deny, &host, port, Some(crate::tf!("ポート {} は通さない（通すのは {} だけ）", "port {} is not allowed (only {})", port, ALLOWED_PORT)));
        return respond(&mut client, 403, "Forbidden");
    }
    match (sh.connector)(&host, port) {
        Err(e) => {
            // エラーの本文も残す（名前が引けない・拒否された、などの本当の理由）。制御文字は除き、長さを切る
            let detail: String = e.to_string().chars().filter(|c| !c.is_control()).take(200).collect();
            sh.record(Verdict::Allow, &host, port, Some(crate::tf!("つなげなかった（{}: {}）", "could not connect ({}: {})", e.kind(), detail)));
            respond(&mut client, 502, "Bad Gateway");
        }
        Ok(mut up) => {
            sh.record(Verdict::Allow, &host, port, None);
            if client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").is_err() {
                return;
            }
            if !rest.is_empty() && up.write_all(&rest).is_err() {
                return;
            }
            relay(client, up, sh, epoch);
        }
    }
}

fn relay(client: TcpStream, up: TcpStream, sh: &Arc<Shared>, epoch: usize) {
    let _ = client.set_read_timeout(Some(POLL));
    let _ = up.set_read_timeout(Some(POLL));
    let _ = client.set_write_timeout(Some(WRITE_TIMEOUT));
    let _ = up.set_write_timeout(Some(WRITE_TIMEOUT));
    let (c2, u2) = match (client.try_clone(), up.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return,
    };
    let sh2 = sh.clone();
    // 最後に何かが流れた時刻は、両方向で共有する（大きなものを受け取る間、こちらから何も送らなくても、閉じない）
    let last = Arc::new(Mutex::new(Instant::now()));
    let last2 = last.clone();
    let t = thread::spawn(move || pump(c2, u2, &sh2, &last2, epoch));
    pump(up, client, sh, &last, epoch);
    let _ = t.join();
}

/// `from` から読んで `to` へ書く。読み終えたら、`to` の書く側だけを閉じる（もう一方向は、そちらの終わりを待つ）
fn pump(mut from: TcpStream, mut to: TcpStream, sh: &Arc<Shared>, last: &Mutex<Instant>, epoch: usize) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        if sh.stop.load(Ordering::SeqCst) || sh.epoch.load(Ordering::SeqCst) != epoch {
            let _ = from.shutdown(Shutdown::Both);
            let _ = to.shutdown(Shutdown::Both);
            return;
        }
        match from.read(&mut buf) {
            Ok(0) => {
                let _ = to.shutdown(Shutdown::Write);
                return;
            }
            Ok(n) => {
                *last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                if last.lock().unwrap_or_else(|e| e.into_inner()).elapsed() >= sh.idle_timeout {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

/// 利用者が押す、道具ごとのボタン。押したものだけの宛先を、その実行の間だけ開ける（design.md の「決めたこと」）
/// 取得と実行が 1 回の操作のコマンドか（`uvx …`・`uv tool run …`）。動かす段で PyPI を開けたままにするかの、唯一の根拠
pub fn is_uvx_command(argv: &[String]) -> bool {
    matches!(argv, [a, ..] if a == "uvx") || matches!(argv, [a, b, c, ..] if a == "uv" && b == "tool" && c == "run")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Uvx,
    Pip,
    Npm,
    GitHub,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Uvx, Tool::Pip, Tool::Npm, Tool::GitHub];

    /// 画面・コマンドでの名前
    pub fn as_str(self) -> &'static str {
        match self {
            Tool::Uvx => "uvx",
            Tool::Pip => "pip",
            Tool::Npm => "npm",
            Tool::GitHub => "github",
        }
    }

    pub fn parse(s: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.as_str() == s.trim().to_ascii_lowercase())
    }

    /// この道具のために開ける宛先（名前の完全一致・443 のみ）。**ワイルドカードは使わない**
    pub fn hosts(self) -> &'static [&'static str] {
        match self {
            Tool::Uvx | Tool::Pip => &["pypi.org", "files.pythonhosted.org"],
            Tool::Npm => &["registry.npmjs.org"],
            Tool::GitHub => &["github.com", "codeload.github.com"],
        }
    }
}

/// 押したボタンの宛先を、重ならないように並べる（押した順を保つ）
pub fn hosts_for(tools: &[Tool]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for t in tools {
        for h in t.hosts() {
            if !out.contains(h) {
                out.push(h);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// 許可リストを空にすると、あとの要求は拒否され、すでに開いているトンネルも切れる。不正な名前では、何も変わらない
    #[test]
    fn emptying_the_allow_list_denies_new_requests_and_cuts_open_tunnels() {
        let (p, _) = proxy(&["allowed.test"]);
        let (head, mut open) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        open.write_all(b"before").unwrap();
        let mut b = [0u8; 6];
        open.read_exact(&mut b).unwrap();
        // 不正な名前では、変わらない（開いたトンネルも、そのまま）
        assert!(p.set_allow(&["*.test"]).is_err());
        open.write_all(b"again!").unwrap();
        open.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"again!");
        p.set_allow(&[]).unwrap();
        // 開いていたトンネルは、切れる
        open.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = open.write_all(b"after");
        let r = open.read(&mut b);
        assert!(matches!(r, Ok(0) | Err(_)) && !matches!(&r, Err(e) if e.kind() == io::ErrorKind::WouldBlock), "切れる: {r:?}");
        // 新しい要求は、許可していた名前でも、拒否される
        let (head, _s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        assert!(p.entries().iter().any(|e| e.verdict == Verdict::Deny && e.host == "allowed.test"));
        // もう一度開ける（入れ替えは、双方向）
        p.set_allow(&["allowed.test"]).unwrap();
        let (head, _s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    }

    #[test]
    fn each_tool_opens_only_its_own_hosts_and_every_host_is_valid() {
        assert_eq!(Tool::Pip.hosts(), ["pypi.org", "files.pythonhosted.org"]);
        assert_eq!(Tool::Uvx.hosts(), Tool::Pip.hosts());
        assert_eq!(Tool::Npm.hosts(), ["registry.npmjs.org"]);
        assert_eq!(Tool::GitHub.hosts(), ["github.com", "codeload.github.com"]);
        assert!(!Tool::Npm.hosts().contains(&"github.com"), "押していない道具の宛先は開かない");
        for t in Tool::ALL {
            for h in t.hosts() {
                assert!(h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && !h.contains('*'), "{h}");
            }
            // 起動時の検証（許可リストの形）も通る
            EgressProxy::start(LO, t.hosts()).unwrap();
        }
    }

    #[test]
    fn pressed_buttons_are_merged_without_duplicates_and_nothing_pressed_opens_nothing() {
        assert!(hosts_for(&[]).is_empty());
        assert_eq!(hosts_for(&[Tool::Pip, Tool::Uvx, Tool::Npm]), ["pypi.org", "files.pythonhosted.org", "registry.npmjs.org"]);
        assert_eq!(Tool::parse(" PIP "), Some(Tool::Pip));
        assert_eq!(Tool::parse("github"), Some(Tool::GitHub));
        assert_eq!(Tool::parse("cargo"), None);
        for t in Tool::ALL {
            assert_eq!(Tool::parse(t.as_str()), Some(t));
        }
    }

    use super::*;
    use std::net::Ipv4Addr;

    const LO: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    /// つながれた分を、そのまま返すサーバー（宛先の代わり）
    fn echo_server() -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                thread::spawn(move || {
                    let mut b = [0u8; 1024];
                    loop {
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if s.write_all(&b[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        a
    }

    type Calls = Arc<Mutex<Vec<(String, u16)>>>;

    /// 呼ばれた宛先を覚えて、エコーサーバーへつなぐ偽の接続
    fn fake(echo: SocketAddr) -> (Connector, Calls) {
        let calls: Calls = Arc::new(Mutex::new(Vec::new()));
        let c2 = calls.clone();
        let c: Connector = Arc::new(move |h: &str, p: u16| {
            c2.lock().unwrap().push((h.to_string(), p));
            TcpStream::connect(echo)
        });
        (c, calls)
    }

    fn proxy(allow: &[&str]) -> (EgressProxy, Calls) {
        let (c, calls) = fake(echo_server());
        (EgressProxy::start_with(LO, allow, c).unwrap(), calls)
    }

    /// 要求を送り、応答の先頭（空行まで）と、つながったままの接続を返す
    fn request(p: &EgressProxy, req: &[u8]) -> (String, TcpStream) {
        let mut s = TcpStream::connect(p.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(req).unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if s.read(&mut b).unwrap_or(0) == 0 {
                break;
            }
            head.push(b[0]);
        }
        (String::from_utf8_lossy(&head).into_owned(), s)
    }

    fn connect_req(target: &str) -> Vec<u8> {
        format!("CONNECT {t} HTTP/1.1\r\nHost: {t}\r\n\r\n", t = target).into_bytes()
    }

    #[test]
    fn allowed_host_is_tunnelled_and_logged() {
        let (p, calls) = proxy(&["allowed.test"]);
        let (head, mut s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        s.write_all(b"hello").unwrap();
        let mut got = [0u8; 5];
        s.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
        let e = p.entries();
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].verdict, e[0].host.as_str(), e[0].port, e[0].reason.is_none()), (Verdict::Allow, "allowed.test", 443, true));
        assert_eq!(calls.lock().unwrap().as_slice(), &[("allowed.test".to_string(), 443)]);
    }

    #[test]
    fn host_not_in_the_list_is_refused_without_connecting() {
        let (p, calls) = proxy(&["allowed.test"]);
        let (head, _s) = request(&p, &connect_req("other.test:443"));
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(p.denied_hosts(), vec!["other.test".to_string()]);
        assert!(p.allowed_hosts().is_empty());
    }

    #[test]
    fn matching_is_exact_and_lowercased_not_a_suffix_or_userinfo_trick() {
        let (p, calls) = proxy(&["allowed.test"]);
        for bad in [
            "evil-allowed.test:443",
            "allowed.test.evil.test:443",
            "sub.allowed.test:443",
            "allowed.test@evil.test:443",
            "allowed.test.:443",
            "al\u{0}lowed.test:443",
        ] {
            let (head, _s) = request(&p, &connect_req(bad));
            assert!(head.starts_with("HTTP/1.1 403"), "{bad}: {head}");
        }
        assert!(calls.lock().unwrap().is_empty());
        let (head, _s) = request(&p, &connect_req("ALLOWED.Test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn only_port_443_is_tunnelled_even_for_an_allowed_host() {
        let (p, calls) = proxy(&["allowed.test"]);
        for port in ["22", "80", "8443", "0"] {
            let (head, _s) = request(&p, &connect_req(&format!("allowed.test:{port}")));
            assert!(head.starts_with("HTTP/1.1 403"), "{port}: {head}");
        }
        assert!(calls.lock().unwrap().is_empty());
        let e = p.entries();
        assert!(e.iter().all(|x| x.verdict == Verdict::Deny && x.host == "allowed.test"));
    }

    #[test]
    fn plain_http_get_is_not_passed_and_is_logged_as_denied() {
        let (p, calls) = proxy(&["allowed.test"]);
        let (head, _s) = request(&p, b"GET http://allowed.test/x HTTP/1.1\r\nHost: allowed.test\r\n\r\n");
        assert!(head.starts_with("HTTP/1.1 405"), "{head}");
        assert!(calls.lock().unwrap().is_empty());
        let e = p.entries();
        assert_eq!((e[0].verdict, e[0].host.as_str()), (Verdict::Deny, "allowed.test"));
    }

    #[test]
    fn malformed_and_oversized_requests_are_rejected() {
        let (p, calls) = proxy(&["allowed.test"]);
        let (head, _s) = request(&p, b"\r\n\r\n");
        assert!(head.starts_with("HTTP/1.1 400"), "{head}");
        let (head, _s) = request(&p, b"CONNECT nocolon HTTP/1.1\r\n\r\n");
        assert!(head.starts_with("HTTP/1.1 400"), "{head}");
        let mut big = b"CONNECT allowed.test:443 HTTP/1.1\r\nX: ".to_vec();
        big.extend(vec![b'A'; 8300 - big.len()]);
        let mut s = TcpStream::connect(p.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(&big).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 431"), "{out}");
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn allowed_but_unreachable_is_logged_as_allow_with_a_reason() {
        let c: Connector = Arc::new(|_, _| Err(io::Error::other("failed to lookup address:\n\u{1b}[2J nodename nor servname provided")));
        let p = EgressProxy::start_with(LO, &["allowed.test"], c).unwrap();
        let (head, _s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 502"), "{head}");
        let e = p.entries();
        assert_eq!((e[0].verdict, e[0].reason.is_some()), (Verdict::Allow, true));
        // 本当の理由（エラーの本文）が、記録に残る。制御文字は残らない
        let r = e[0].reason.clone().unwrap();
        assert!(r.contains("failed to lookup address") && r.contains("nodename nor servname provided"), "{r}");
        assert!(!r.chars().any(|c| c.is_control()), "{r:?}");
        // 長すぎるものは、切る
        let long = "x".repeat(5000);
        let c2: Connector = Arc::new(move |_, _| Err(io::Error::other(long.clone())));
        let p2 = EgressProxy::start_with(LO, &["allowed.test"], c2).unwrap();
        let _ = request(&p2, &connect_req("allowed.test:443"));
        assert!(p2.entries()[0].reason.as_ref().unwrap().chars().count() < 300);
    }

    #[test]
    fn denied_hosts_are_unique_and_in_first_seen_order() {
        let (p, _) = proxy(&["allowed.test"]);
        for h in ["b.test", "a.test", "b.test"] {
            let _ = request(&p, &connect_req(&format!("{h}:443")));
        }
        assert_eq!(p.denied_hosts(), vec!["b.test".to_string(), "a.test".to_string()]);
        let e = p.entries();
        assert_eq!(e.len(), 2, "同じ宛先・ポート・理由は、1 件にまとめる");
        assert_eq!((e[0].host.as_str(), e[0].count, e[1].host.as_str(), e[1].count), ("b.test", 2, "a.test", 1));
    }

    #[test]
    fn log_text_has_no_control_characters() {
        let (p, _) = proxy(&["allowed.test"]);
        let _ = request(&p, &connect_req("ev\u{1b}[31mil.test:443"));
        assert!(p.entries()[0].host.chars().all(|c| !c.is_control()));
    }

    #[test]
    fn stop_closes_the_listener_and_ends_tunnels() {
        let (mut p, _) = proxy(&["allowed.test"]);
        let addr = p.addr();
        let (head, mut s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"));
        p.stop();
        assert!(TcpStream::connect(addr).is_err());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 8];
        let r = s.read(&mut b);
        assert!(matches!(r, Ok(0) | Err(_)), "{r:?}");
        p.stop();
    }

    #[test]
    fn each_start_gets_its_own_free_port() {
        let (a, _) = proxy(&["a.test"]);
        let (b, _) = proxy(&["a.test"]);
        assert_ne!(a.addr().port(), 0);
        assert_ne!(a.addr().port(), b.addr().port());
    }

    #[test]
    fn never_listens_on_all_addresses_and_rejects_bad_allow_entries() {
        let (c, _) = fake(echo_server());
        assert!(EgressProxy::start_with(IpAddr::V4(Ipv4Addr::UNSPECIFIED), &["a.test"], c.clone()).is_err());
        for bad in ["*.a.test", "", "a.test/x", "a b", "a.test:443"] {
            assert!(EgressProxy::start_with(LO, &[bad], c.clone()).is_err(), "{bad:?}");
        }
    }

    /// 実機の確認（Apple Container・`--internal`・手元の `python:3.12-slim`）。
    /// 二重の鍵: `#[ignore]` と環境変数 `MRTRIAL_LIVE_CONTAINER=1`。外へ出るのは、許可した `example.com` への接続だけ。
    /// 実行: `MRTRIAL_LIVE_CONTAINER=1 cargo test -p mrtrial live_internal_network -- --ignored --nocapture`
    /// （`live_` だけだと、LLM を呼ぶ `live_injection_all_cases` も当たる。そちらは `MRTRIAL_ALLOW_LLM=1` が無ければ何もしない）
    #[test]
    #[ignore]
    fn live_internal_network_reaches_only_the_allowed_host_through_the_proxy() {
        use std::process::Command;
        if std::env::var("MRTRIAL_LIVE_CONTAINER").as_deref() != Ok("1") {
            return;
        }
        const NET: &str = "mrtrial-egress-live-net";
        const CT: &str = "mrtrial-egress-live";
        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for a in [vec!["stop", CT], vec!["delete", "-f", CT], vec!["network", "delete", NET]] {
                    let _ = Command::new("container").args(&a).output();
                }
            }
        }
        let _cleanup = Cleanup;
        let ok = |a: &[&str]| Command::new("container").args(a).output().unwrap();
        assert!(ok(&["network", "create", "--internal", NET]).status.success());
        assert!(ok(&["run", "-d", "--rm", "--name", CT, "--network", NET, "python:3.12-slim", "sleep", "120"]).status.success());
        thread::sleep(Duration::from_secs(2));
        let gw = String::from_utf8(
            ok(&["exec", CT, "python", "-c", "import socket,struct\nfor l in open('/proc/net/route').read().split('\\n')[1:]:\n f=l.split()\n if len(f)>2 and f[1]=='00000000': print(socket.inet_ntoa(struct.pack('<L',int(f[2],16))))"]).stdout,
        )
        .unwrap();
        let gw: IpAddr = gw.trim().parse().expect("gateway address");
        let p = EgressProxy::start(gw, &["example.com"]).unwrap();
        let proxy = format!("http://{}", p.addr());
        let run = |url: &str, use_proxy: bool| -> String {
            let env = if use_proxy { format!("https_proxy={proxy} ") } else { String::new() };
            let code = format!("import urllib.request as u\ntry:\n print(u.urlopen('{url}',timeout=8).status)\nexcept Exception as e:\n print('ERR', e)");
            let o = ok(&["exec", CT, "sh", "-c", &format!("{env}python -c \"{}\"", code.replace('"', "\\\""))]);
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        assert_eq!(run("https://example.com", true), "200");
        let denied = run("https://example.org", true);
        assert!(denied.starts_with("ERR") && denied.contains("403"), "{denied}");
        let direct = run("https://1.1.1.1", false);
        assert!(direct.starts_with("ERR"), "{direct}");
        assert_eq!(p.allowed_hosts(), vec!["example.com".to_string()]);
        assert_eq!(p.denied_hosts(), vec!["example.org".to_string()]);
        println!("live ok: proxy {} entries={:?}", p.addr(), p.entries().iter().map(|e| (e.verdict, e.host.clone())).collect::<Vec<_>>());
    }

    // ---- MCR の指摘への対応（2026-12-16）: 上限・転送・無通信の時間・Mac 自身への接続 ----

    /// 拒否の宛先で記録の枠を埋められても、許可の記録は必ず残る。同じ宛先は件数で数え、枠を使わない
    #[test]
    fn denied_flood_cannot_push_out_allowed_entries_and_same_host_is_counted_not_stored() {
        let (p, _) = proxy(&["allowed.test"]);
        let sh = &p.shared;
        for i in 0..(MAX_DENY_KEYS + 5) {
            sh.record(Verdict::Deny, &format!("junk{i}.test"), 443, Some("x".into()));
        }
        let deny = |p: &EgressProxy| p.entries().iter().filter(|e| e.verdict == Verdict::Deny).count();
        assert_eq!(deny(&p), MAX_DENY_KEYS, "拒否の種類の上限");
        assert_eq!(p.dropped(), 5, "上限を超えた新しい拒否は、数だけ数える");
        // 枠が埋まったあとでも、許可は残る。すでにある拒否の宛先は、件数が増える
        sh.record(Verdict::Allow, "allowed.test", 443, None);
        sh.record(Verdict::Allow, "allowed.test", 443, None);
        sh.record(Verdict::Deny, "junk0.test", 443, Some("x".into()));
        let e = p.entries();
        let a = e.iter().find(|e| e.verdict == Verdict::Allow).expect("許可の記録は、必ず残る");
        assert_eq!((a.host.as_str(), a.count), ("allowed.test", 2));
        assert_eq!(e.iter().find(|e| e.host == "junk0.test").unwrap().count, 2);
        assert_eq!(p.dropped(), 5, "すでにある宛先は、落とした数に入らない");
        assert_eq!(p.allowed_hosts(), vec!["allowed.test".to_string()]);
    }

    /// 接続の要求と同じ送りで、続きのデータが届いても、そのまま宛先へ渡る
    #[test]
    fn data_that_arrives_together_with_the_connect_request_is_forwarded() {
        let (p, _) = proxy(&["allowed.test"]);
        let mut req = connect_req("allowed.test:443");
        req.extend_from_slice(b"hello");
        let (head, mut s) = request(&p, &req);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let mut got = [0u8; 5];
        s.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello", "要求と一緒に届いた分が、宛先へ渡って、返ってくる");
    }

    /// 本物の接続は、Mac 自身を指す名前には、つながない。待ち受けには、接続が来ない
    #[test]
    fn the_real_connector_never_connects_to_this_mac_even_when_the_name_is_allowed() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let port = l.local_addr().unwrap().port();
        let e = real_connector()("localhost", port).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e:?}");
        thread::sleep(Duration::from_millis(150));
        assert!(matches!(l.accept(), Err(ref e) if e.kind() == io::ErrorKind::WouldBlock), "待ち受けに、接続が来てはいけない");
        // 中継を通しても同じ: 許可した名前が Mac 自身を指すと、つなげず、502 になる（許可の記録には、理由が付く）
        let p = EgressProxy::start(LO, &["localhost"]).unwrap();
        let (head, _s) = request(&p, &connect_req("localhost:443"));
        assert!(head.starts_with("HTTP/1.1 502"), "{head}");
        let en = p.entries();
        assert_eq!((en[0].verdict, en[0].reason.is_some()), (Verdict::Allow, true));
    }

    /// 同時接続の上限: 64 本で埋まり、65 本目は閉じられる。1 本閉じれば、次が通る
    #[test]
    fn the_connection_limit_closes_the_65th_and_frees_a_slot_when_one_closes() {
        let (p, _) = proxy(&["allowed.test"]);
        let mut idle: Vec<TcpStream> = (0..MAX_CONNS).map(|_| TcpStream::connect(p.addr()).unwrap()).collect();
        let t = Instant::now();
        while p.shared.active.load(Ordering::SeqCst) < MAX_CONNS && t.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(p.shared.active.load(Ordering::SeqCst), MAX_CONNS);
        let mut over = TcpStream::connect(p.addr()).unwrap();
        over.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut b = [0u8; 16];
        let r = over.read(&mut b);
        assert!(matches!(r, Ok(0) | Err(_)) && !matches!(&r, Err(e) if e.kind() == io::ErrorKind::WouldBlock), "65 本目は、すぐ閉じられる: {r:?}");
        // 1 本閉じる → 枠が空き、次の接続が通る
        drop(idle.pop());
        let t = Instant::now();
        while p.shared.active.load(Ordering::SeqCst) >= MAX_CONNS && t.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(10));
        }
        let (head, _s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    }

    /// 大きなものを受け取る間は、こちらから何も送らなくても、閉じない（無通信の時間は、両方向でまとめて数える）
    #[test]
    fn a_one_way_download_is_not_cut_while_data_keeps_arriving() {
        // 宛先: つながると、150ms ごとに 1 バイトを 8 回送って閉じる
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                for _ in 0..8 {
                    thread::sleep(Duration::from_millis(150));
                    if s.write_all(b"x").is_err() {
                        return;
                    }
                }
            }
        });
        let c: Connector = Arc::new(move |_, _| TcpStream::connect(addr));
        // 無通信の上限は 500ms。合計の受信は約 1.2 秒で、それより長い
        let p = EgressProxy::start_inner(LO, &["allowed.test"], c, Duration::from_millis(500)).unwrap();
        let (head, mut s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        assert_eq!(all.len(), 8, "8 バイトすべてが届く（途中で切られない）");
    }

    /// 両方向とも止まっていれば、無通信の上限で閉じる
    #[test]
    fn a_tunnel_with_no_traffic_in_either_direction_is_closed_after_the_idle_limit() {
        let c = fake(echo_server()).0;
        let p = EgressProxy::start_inner(LO, &["allowed.test"], c, Duration::from_millis(400)).unwrap();
        let (head, mut s) = request(&p, &connect_req("allowed.test:443"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let t = Instant::now();
        let mut b = [0u8; 8];
        let r = s.read(&mut b);
        assert!(matches!(r, Ok(0) | Err(_)), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(4), "上限（400ms）のあとに、閉じられる: {:?}", t.elapsed());
    }

    /// 取得と実行が 1 回の操作のコマンドの判定（動かす段で PyPI を開けたままにするか・拒否の案内で uvx を勧めるかの、唯一の根拠）。
    /// `uvx …` と `uv tool run …` だけが真。インストールだけのもの・名前に含むだけのものは偽
    #[test]
    fn is_uvx_command_is_true_only_for_commands_that_fetch_and_run() {
        let v = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        for yes in ["uvx x", "uvx", "uvx --no-cache ruff --version", "uv tool run x", "uv tool run --from x y"] {
            assert!(is_uvx_command(&v(yes)), "真のはず: {yes}");
        }
        for no in ["uv pip install x", "uv tool install x", "uv tool", "uv tool runx", "uv", "pip install uvx", "python -m uvx", "npx uvx", "UVX x", "env uvx x", "sudo uv tool run x", ""] {
            assert!(!is_uvx_command(&v(no)), "偽のはず: {no:?}");
        }
        assert!(!is_uvx_command(&[]), "空");
    }

    #[test]
    fn forbidden_addresses_are_not_connected_to() {
        for ip in ["127.0.0.1", "0.0.0.0", "169.254.1.1", "::1", "::", "fe80::1", "::ffff:127.0.0.1", "224.0.0.1"] {
            assert!(forbidden_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "140.82.112.3", "2606:4700:4700::1111", "192.168.1.1"] {
            assert!(!forbidden_ip(ip.parse().unwrap()), "{ip}");
        }
    }
}
