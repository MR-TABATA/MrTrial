//! 隔離の口（段階 7）。実行の流れ（`run.rs`）は、この口の後ろに何があるかを知らない。
//!
//! **渡せるものを、型で絞っている**: コンテナを作るときに渡せるのは、名前・イメージ・CPU・メモリと、
//! 公開するポート（`Publish`・1 つだけ・ホスト側は `127.0.0.1` 固定。設計: server-trial.md §5）だけ。
//! マウントは、見本の実行の 2 フォルダ（`SampleMounts`）だけ。環境変数・ボリュームは、渡す手段が無い（渡したくなったら、この型を変える＝目に付く変更になる）。
//! ネットワークは、自分が作った外へ出られないもの（`--internal`）の名前だけ（`ContainerSpec::network`）。外へ出る道は、中継（`egress.rs`）だけにする。
//! 本物の実装（Apple Container）は、まだ無い（§10.6 の 3）。

use anyhow::Result;
use std::time::Duration;

/// 自分が作ったコンテナの目印（片付けで、自分のものだけを探すため）
pub const OWNER_LABEL: &str = "mrtrial=1";

/// コンテナの名前の前につける。他のコンテナを、うっかり消さないため。
pub const NAME_PREFIX: &str = "mrtrial-";

/// 公開するポート。ホスト側のアドレスは `127.0.0.1` 固定（型に、アドレスを持たせない）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Publish {
    pub host_port: u16,
    pub container_port: u16,
}

/// サーバー型で、起動したコマンドの出力を書く、コンテナの中のファイル（固定。任意のパスは読ませない）
pub const SERVER_LOG: &str = "/tmp/server.log";

#[derive(Debug, Clone)]
pub struct ContainerSpec {
    pub name: String,
    pub image: String,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u32>,
    pub publish: Option<Publish>,
    /// コンテナ（＝専用の VM）の中で Docker を動かす。VM の中の権限を広げる（Mac のフォルダや Docker は、渡さない）
    pub nested_docker: bool,
    /// 見本の実行のための、専用の 2 フォルダだけのマウント（本人のファイルは、渡さない）
    pub sample: Option<SampleMounts>,
    /// 付けるネットワーク。`create_internal_network` で作った、自分の名前のものだけ（外へ出られない）。None なら、既定のネットワーク
    pub network: Option<String>,
}

/// 渡せるマウントは、この形だけ: 入力（読み取り専用）と、出力の作業フォルダ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleMounts {
    pub input: std::path::PathBuf,
    pub work: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub struct ExecOutcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: i64,
}

pub trait Isolation {
    fn name(&self) -> &str;
    /// イメージが手元にあるか（無ければ、取得（外向きの通信と容量）が発生する）
    fn image_present(&self, image: &str) -> Result<bool>;
    /// コンテナを作って、起動する（目印のラベルを付ける）
    fn create_and_start(&self, spec: &ContainerSpec) -> Result<()>;
    /// 引数配列のまま実行する（シェルを通さない）。時間切れは `timed_out`
    fn exec(&self, container: &str, argv: &[String], timeout: Duration) -> Result<ExecOutcome>;
    /// 引数配列のまま、バックグラウンドで起動する（シェルを通さない）。出力は `SERVER_LOG` へ。起動できたかだけを返す
    fn start_background(&self, container: &str, argv: &[String]) -> Result<()>;
    /// `SERVER_LOG` の末尾（行数）。ファイルが無ければ空
    fn read_server_log(&self, container: &str, tail_lines: usize) -> Result<String>;
    /// 止めて、消す。無いものを消そうとしても、エラーにしない
    fn stop_and_delete(&self, container: &str) -> Result<()>;
    /// 外へ出られないネットワーク（`--internal`）を、目印のラベルつきで作る。名前は、自分のもの（`NAME_PREFIX` ＋数字）だけ
    fn create_internal_network(&self, name: &str) -> Result<()>;
    /// 自分のネットワークを消す。無いものを消そうとしても、エラーにしない（消えたかは、一覧で確かめる）。コンテナが付いたままだと消せない
    fn delete_network(&self, name: &str) -> Result<()>;
    /// 自分の名前のネットワーク（他のものは含めない）
    fn list_owned_networks(&self) -> Result<Vec<String>>;
    /// これ以降の `exec`・`start_background` に、中継の宛先（`http_proxy`・`https_proxy` など。秘密ではない）を環境変数で渡す。
    /// None なら、環境変数は 1 つも渡さない。ゲートウェイのアドレスは、コンテナを起動してから Mac 側に現れるので、作るときには渡せない
    fn set_exec_proxy(&self, addr: Option<std::net::SocketAddr>);
    /// 自分のネットワークの、ゲートウェイ（Mac 側）のアドレス。コンテナは、ここへだけ届く。中継は、このアドレスだけで待ち受ける
    fn network_gateway(&self, name: &str) -> Result<std::net::IpAddr>;
    /// 目印のラベルが付いたコンテナの名前（他のものは含めない）
    fn list_owned(&self) -> Result<Vec<String>>;
    /// データ置き場の容量（KB）。分からなければ None
    fn data_size_kb(&self) -> Option<u64>;
    /// 利用者が中断した（Ctrl-C）か。立ったら、流れは、残りを実行せずに、片付けへ進む
    fn interrupted(&self) -> bool {
        false
    }
}

/// 隔離で実行できる言語（エコシステム）の表。**計画検査・窓・実行は、この表だけを見る**（唯一の根拠）。
/// 表に無いものは、必ず「未対応」。足すのは、実機で確かめたあと（設計書 sandbox-ecosystems.md §5）。
/// python（実機で成功・失敗・Ctrl-C を確かめた）と node（2026-12-12 実機で `npm install`・`npx` が成功。
/// イメージは `node:lts-slim`＝動く名前で、版が変わる。固定のしかたは未決）。rust・go・git は、イメージが無い。
/// 取得（pull）が要るときは、必ず `--platform linux/arm64` を付ける（付けないと、4 つのプラットフォームを取得して約 6 GB 増える）。
/// uv は、`uv` を含む別のイメージ（2026-12-12 実機: arm64 のみ取得 7 秒・`uv` 0.9.30・`uvx ruff --version`・`pip install` が成功。
/// 版は、動く名前で、固定していない）。`python:3.12-slim` には uv が無い（実機で `uvx` が失敗）ので、python とは分ける。
pub const SANDBOX_IMAGES: &[(&str, &str)] = &[
    ("python", "python:3.12-slim"),
    ("node", "node:lts-slim"),
    ("uv", "ghcr.io/astral-sh/uv:python3.12-bookworm-slim"),
    // Apple Container の VM の中で dockerd を動かす（2026-12-14 実機: compose の build・healthcheck・サービス名の解決・
    // 127.0.0.1 への公開が成功）。版は、動く名前で、固定していない
    ("docker", DOCKER_IMAGE),
];

pub const DOCKER_IMAGE: &str = "docker:dind";

/// リポジトリの中身が要るコマンド（`docker build` / `docker compose`）は、この中に clone して実行する
pub const REPO_DIR: &str = "/tmp/repo";

pub fn needs_repo(argv: &[String]) -> bool {
    matches!(argv, [a, b, ..] if a == "docker" && (b == "build" || b == "compose"))
}

/// 言語ごとのイメージ。表に無ければ None（隔離で実行できない）
pub fn image_for(ecosystem: &str) -> Option<&'static str> {
    SANDBOX_IMAGES.iter().find(|(e, _)| *e == ecosystem).map(|(_, i)| *i)
}

/// 隔離で実行できる言語の名前（表の順）。「未対応」の理由に出す
pub fn supported_ecosystems() -> Vec<&'static str> {
    SANDBOX_IMAGES.iter().map(|(e, _)| *e).collect()
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct State {
        /// 呼ばれた順の記録
        pub calls: Vec<String>,
        /// exec に渡された引数配列（そのまま）
        pub exec_argvs: Vec<Vec<String>>,
        /// start_background に渡された引数配列
        pub background_argvs: Vec<Vec<String>>,
        /// read_server_log の返り値
        pub server_log: String,
        /// true なら、start_background が失敗する
        pub fail_background: bool,
        /// true なら、read_server_log が失敗する
        pub fail_log_read: bool,
        /// 作るときに渡された公開ポート
        pub published: Vec<Option<Publish>>,
        /// 作るときに渡された、中で Docker を動かす指定
        pub nested: Vec<bool>,
        /// 作るときに渡されたマウント
        pub mounts: Vec<Option<SampleMounts>>,
        /// 見本の実行で、コンテナが書いたことにするファイル（名前, 中身）
        pub writes: Vec<(String, String)>,
        /// exec の結果（先頭から使う。空なら、成功を返す）
        pub script: VecDeque<Result<ExecOutcome, String>>,
        pub containers: Vec<String>,
        /// 今ある（自分の）ネットワーク
        pub networks: Vec<String>,
        /// 作るときに渡されたネットワーク
        pub attached: Vec<Option<String>>,
        /// いま設定されている、中継の宛先
        pub exec_proxy: Option<std::net::SocketAddr>,
        /// exec のたびに呼ばれる（そのときの中継の宛先つき）。コンテナの中の通信の代わりに、試験が中継へつなぐために使う
        pub on_exec: Option<std::sync::Arc<dyn Fn(Option<std::net::SocketAddr>) + Send + Sync>>,
        /// start_background のたびに、渡された中継の宛先（サーバー型）
        pub background_proxies: Vec<Option<std::net::SocketAddr>>,
        /// exec のたびに、渡された中継の宛先（渡さなければ None）
        pub exec_proxies: Vec<Option<std::net::SocketAddr>>,
        /// true なら、ネットワークを作れない
        pub fail_network_create: bool,
        /// true なら、ゲートウェイを調べられない
        pub fail_gateway: bool,
        /// true なら、ネットワークを消しても残る
        pub leak_network: bool,
        pub images: Vec<String>,
        pub fail_create: bool,
        /// true なら、stop_and_delete しても、コンテナが残る
        pub leak_on_delete: bool,
        /// この回数だけ、delete しても残る（そのあとは、消える）
        pub leak_deletes_remaining: usize,
        /// data_size_kb の返り値（先頭から使う。尽きたら最後の値）
        pub sizes: VecDeque<u64>,
        pub last_size: Option<u64>,
        /// exec がこの回数に達したら、中断されたことにする
        pub interrupt_after_execs: Option<usize>,
    }

    pub struct FakeIsolation {
        pub state: Mutex<State>,
    }

    impl FakeIsolation {
        pub fn new() -> Self {
            FakeIsolation { state: Mutex::new(State { images: vec!["python:3.12-slim".into()], ..Default::default() }) }
        }
        pub fn ok(stdout: &str) -> Result<ExecOutcome, String> {
            Ok(ExecOutcome { exit_code: Some(0), timed_out: false, stdout: stdout.into(), stderr: String::new(), duration_ms: 5 })
        }
        pub fn exit(code: i32, stderr: &str) -> Result<ExecOutcome, String> {
            Ok(ExecOutcome { exit_code: Some(code), timed_out: false, stdout: String::new(), stderr: stderr.into(), duration_ms: 5 })
        }
        /// 時間切れまでに出た出力つき
        pub fn timeout_with(stdout: &str, stderr: &str) -> Result<ExecOutcome, String> {
            Ok(ExecOutcome { exit_code: None, timed_out: true, stdout: stdout.into(), stderr: stderr.into(), duration_ms: 1000 })
        }
        pub fn timeout() -> Result<ExecOutcome, String> {
            Ok(ExecOutcome { exit_code: None, timed_out: true, stdout: String::new(), stderr: String::new(), duration_ms: 1000 })
        }
    }

    impl Isolation for FakeIsolation {
        fn name(&self) -> &str {
            "fake"
        }
        fn image_present(&self, image: &str) -> Result<bool> {
            let st = self.state.lock().unwrap();
            Ok(st.images.iter().any(|i| i == image))
        }
        fn create_and_start(&self, spec: &ContainerSpec) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.calls.push(format!("create {} {}", spec.name, spec.image));
            if st.fail_create {
                anyhow::bail!("作れませんでした（偽）");
            }
            st.published.push(spec.publish);
            st.attached.push(spec.network.clone());
            st.nested.push(spec.nested_docker);
            st.mounts.push(spec.sample.clone());
            if let Some(m) = &spec.sample {
                for (name, body) in &st.writes {
                    std::fs::write(m.work.join(name), body)?;
                }
            }
            st.containers.push(spec.name.clone());
            Ok(())
        }
        fn start_background(&self, container: &str, argv: &[String]) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            let px = st.exec_proxy;
            st.background_proxies.push(px);
            st.calls.push(format!("background {} {}", container, argv.join(" ")));
            if st.fail_background {
                anyhow::bail!("起動できませんでした（偽）");
            }
            st.background_argvs.push(argv.to_vec());
            Ok(())
        }
        fn read_server_log(&self, _container: &str, _tail_lines: usize) -> Result<String> {
            let st = self.state.lock().unwrap();
            if st.fail_log_read {
                anyhow::bail!("サーバーのログを読めませんでした（偽）");
            }
            Ok(st.server_log.clone())
        }
        fn exec(&self, container: &str, argv: &[String], _timeout: Duration) -> Result<ExecOutcome> {
            let mut st = self.state.lock().unwrap();
            st.calls.push(format!("exec {} {}", container, argv.join(" ")));
            st.exec_argvs.push(argv.to_vec());
            let px = st.exec_proxy;
            st.exec_proxies.push(px);
            if let Some(h) = st.on_exec.clone() {
                drop(st);
                h(px);
                st = self.state.lock().unwrap();
            }
            match st.script.pop_front() {
                Some(Ok(o)) => Ok(o),
                Some(Err(e)) => Err(anyhow::anyhow!(e)),
                None => Ok(FakeIsolation::ok("").unwrap()),
            }
        }
        fn stop_and_delete(&self, container: &str) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.calls.push(format!("delete {}", container));
            if st.leak_deletes_remaining > 0 {
                st.leak_deletes_remaining -= 1;
            } else if !st.leak_on_delete {
                st.containers.retain(|c| c != container);
            }
            Ok(())
        }
        fn list_owned(&self) -> Result<Vec<String>> {
            Ok(self.state.lock().unwrap().containers.clone())
        }
        fn create_internal_network(&self, name: &str) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.calls.push(format!("network-create {}", name));
            if st.fail_network_create {
                anyhow::bail!("ネットワークを作れませんでした（偽）");
            }
            st.networks.push(name.to_string());
            Ok(())
        }
        fn delete_network(&self, name: &str) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.calls.push(format!("network-delete {}", name));
            if !st.leak_network {
                st.networks.retain(|n| n != name);
            }
            Ok(())
        }
        fn list_owned_networks(&self) -> Result<Vec<String>> {
            Ok(self.state.lock().unwrap().networks.clone())
        }
        fn set_exec_proxy(&self, addr: Option<std::net::SocketAddr>) {
            self.state.lock().unwrap().exec_proxy = addr;
        }
        fn network_gateway(&self, name: &str) -> Result<std::net::IpAddr> {
            let mut st = self.state.lock().unwrap();
            st.calls.push(format!("network-gateway {}", name));
            if st.fail_gateway {
                anyhow::bail!("ゲートウェイを調べられませんでした（偽）");
            }
            // 試験では、中継が待ち受けられるように、ループバックを返す
            Ok(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
        }
        fn interrupted(&self) -> bool {
            let st = self.state.lock().unwrap();
            st.interrupt_after_execs.map_or(false, |n| st.exec_argvs.len() >= n)
        }
        fn data_size_kb(&self) -> Option<u64> {
            let mut st = self.state.lock().unwrap();
            if let Some(v) = st.sizes.pop_front() {
                st.last_size = Some(v);
            }
            st.last_size
        }
    }
}
