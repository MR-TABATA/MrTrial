//! 試用シナリオ: GitHub の API で、評価に要るファイルだけを取得する（clone しない・実行しない）。
//!
//! - 取得先は `https://api.github.com/` だけ。未認証（トークンは読まない）。
//! - HTTP は `curl` を引数配列で呼ぶ（シェルを通さない）。テストでは `HttpGet` を差し替える。
//! - 上限（ファイル数・大きさ）は初期値。超えたものは、捨てた理由つきで記録する（`truncated`）。

use super::url::RepoRef;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::process::Command;

const API_PREFIX: &str = "https://api.github.com/";

pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait HttpGet {
    fn get(&self, url: &str, accept: &str, max_bytes: u64) -> Result<HttpResponse>;
}

/// `curl` で取得する実装。
pub struct CurlGet;

impl HttpGet for CurlGet {
    fn get(&self, url: &str, accept: &str, max_bytes: u64) -> Result<HttpResponse> {
        if !url.starts_with(API_PREFIX) {
            bail!("{}", crate::tf!("許可していない取得先です（api.github.com のみ）: {}", "Not an allowed address (api.github.com only): {}", url));
        }
        let output = Command::new("curl")
            .args([
                "-sS",
                "-L",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "3",
                "--max-time",
                "20",
                "--max-filesize",
            ])
            .arg(max_bytes.to_string())
            .arg("-H")
            .arg(format!("Accept: {}", accept))
            .args([
                "-H",
                "User-Agent: mrtrial",
                "-H",
                "X-GitHub-Api-Version: 2022-11-28",
                "-w",
                "\n%{http_code}",
                "--",
            ])
            .arg(url)
            .output()
            .context(crate::tr!("curl を実行できませんでした", "Could not run curl"))?;
        if !output.status.success() {
            let code = output.status.code().unwrap_or(-1);
            let err = String::from_utf8_lossy(&output.stderr);
            if code == 63 {
                bail!("{}", crate::tf!("応答が大きすぎます（上限 {} バイト）: {}", "The response is too large (limit {} bytes): {}", max_bytes, url));
            }
            bail!("{}", crate::tf!("curl が失敗しました（終了コード {}）: {}", "curl failed (exit code {}): {}", code, err.trim()));
        }
        let idx = output
            .stdout
            .iter()
            .rposition(|b| *b == b'\n')
            .ok_or_else(|| anyhow!("{}", crate::tr!("curl の出力にステータスがありません", "No status in curl's output")))?;
        let status: u16 = std::str::from_utf8(&output.stdout[idx + 1..])?
            .trim()
            .parse()
            .context(crate::tr!("HTTP ステータスを読めませんでした", "Could not read the HTTP status"))?;
        Ok(HttpResponse {
            status,
            body: output.stdout[..idx].to_vec(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_listing: usize,
    /// 窓で読むための、利用者の言語（`ja`・`zh-Hant-TW` など）。その言語の README があれば、表示用に 1 件だけ足す
    pub readme_lang: Option<String>,
    /// 精査: 設定・説明のファイル（`.mcp.json`・`skills/*/SKILL.md`・`commands/*.md`・`agents/*.md`）を、必ず読む候補に足す。
    /// コードは読まない。一読（既定）では、足さない
    pub required_reads: bool,
}

/// 精査の、読むファイル数の上限（実在のプラグイン 4 件の測定から。`plugin-eval/design.md` の決めたこと 18。一読の 12 件は変えない）
pub const DEPTH2_MAX_FILES: usize = 40;

impl Limits {
    /// 精査の上限: 件数は `DEPTH2_MAX_FILES`、1 ファイル・合計の大きさは一読と同じ。設定・説明のファイルを必ず読む候補に足す
    pub fn depth2() -> Self {
        Limits { max_files: DEPTH2_MAX_FILES, required_reads: true, ..Limits::default() }
    }
}

impl Default for Limits {
    /// 初期値（実際に回して調整する。根拠のある数字ではない）。
    fn default() -> Self {
        Limits {
            readme_lang: None,
            required_reads: false,
            max_files: 12,
            max_file_bytes: 100_000,
            max_total_bytes: 400_000,
            max_listing: 300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FetchedFile {
    pub path: String,
    pub bytes: u64,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchResult {
    pub owner: String,
    pub repo: String,
    pub default_branch: String,
    pub ref_sha: String,
    pub description: Option<String>,
    pub license: Option<String>,
    /// GitHub の topics（似たものを探すときの、初めの検索語に使う）
    pub topics: Vec<String>,
    /// GitHub 側でファイル一覧が切り詰められた
    pub tree_truncated: bool,
    /// こちらの上限で、候補の一部を読まなかった
    pub truncated: bool,
    /// 通信の失敗で、読めなかったファイルがある（取り直せば読めるかもしれない）
    pub incomplete: bool,
    pub files: Vec<FetchedFile>,
    pub skipped: Vec<Skipped>,
    /// リポジトリ全体のパス一覧（先頭から `max_listing` 件まで）
    pub listing: Vec<String>,
    pub listing_total: usize,
}

impl FetchResult {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }
}

#[derive(Debug, Clone)]
struct TreeEntry {
    path: String,
    size: u64,
}

fn encode_path(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn is_hex_sha(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

fn check_status(resp: &HttpResponse, what: &str) -> Result<()> {
    match resp.status {
        200 => Ok(()),
        404 => bail!("{}", crate::tf!("{}: 見つかりません（存在しない、または非公開です）", "{}: not found (it does not exist or is private)", what)),
        403 | 429 => bail!(
            "{}", crate::tf!("{}: GitHub API の回数上限に当たった可能性があります（未認証・HTTP {}）。しばらく待ってからやり直してください", "{}: probably hit the GitHub API rate limit (unauthenticated, HTTP {}). Wait a while and try again",
            what,
            resp.status)),
        s => bail!("{}: HTTP {}", what, s),
    }
}

/// topic の形（英小文字・数字・ハイフン）。検索語に混ぜるので、この形だけを通す
fn is_topic(t: &str) -> bool {
    !t.is_empty() && t.len() <= 50 && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// 検索の 1 件
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub repo: String,
    pub url: String,
    pub description: Option<String>,
    pub stars: u64,
    pub language: Option<String>,
    pub updated_at: String,
}

/// 登録の前に読むための README（`GET /repos/{owner}/{repo}/readme`）。README が無ければ None。
/// 返る文章は、外から来る信頼できない文章。表示するだけ（保存・評価・実行をしない）
pub fn fetch_readme(http: &dyn HttpGet, repo: &RepoRef) -> Result<Option<String>> {
    let url = format!("{}repos/{}/{}/readme", API_PREFIX, repo.owner, repo.repo);
    let resp = http.get(&url, "application/vnd.github.raw+json", 300_000)?;
    if resp.status == 404 {
        return Ok(None);
    }
    check_status(&resp, "README")?;
    Ok(Some(String::from_utf8_lossy(&resp.body).into_owned()))
}

/// GitHub のリポジトリ検索（`GET /search/repositories`・認証なし・1 分に 10 回まで）。LLM は使わない。
/// 返る文章は、外から来る信頼できない文章。表示するだけ
pub fn search_repos(http: &dyn HttpGet, query: &str, per_page: u32) -> Result<Vec<SearchHit>> {
    let q = query.trim();
    if q.is_empty() {
        bail!("{}", crate::tr!("検索する言葉を入れてください", "Enter something to search for"));
    }
    if q.chars().count() > 256 || q.chars().any(|c| c.is_control()) {
        bail!("{}", crate::tr!("検索する言葉は、256 文字まで（改行などは使えません）", "Search words: up to 256 characters (no line breaks)"));
    }
    let encoded: String = q
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{:02X}", b),
        })
        .collect();
    let url = format!("{}search/repositories?per_page={}&q={}", API_PREFIX, per_page.clamp(1, 50), encoded);
    let resp = http.get(&url, "application/vnd.github+json", 3_000_000)?;
    if resp.status == 422 {
        bail!("{}", crate::tr!("検索: GitHub が、この言葉を受け付けませんでした（HTTP 422）", "Search: GitHub did not accept these words (HTTP 422)"));
    }
    check_status(&resp, crate::tr!("検索", "Search"))?;
    let body = parse_json(&resp, crate::tr!("検索", "Search"))?;
    let items = body["items"].as_array().ok_or_else(|| anyhow!("{}", crate::tr!("検索: 結果の形が想定と違います", "Search: unexpected result format")))?;
    Ok(items
        .iter()
        .filter_map(|i| {
            // 登録できる形の名前だけを出す。URL は、名前から作り直す（返ってきた URL は使わない）
            let name = i["full_name"].as_str()?;
            if name.split('/').count() != 2 {
                return None;
            }
            let url = format!("https://github.com/{name}");
            let parsed = super::url::parse_github_url(&url).ok()?;
            Some(SearchHit {
                repo: format!("{}/{}", parsed.owner, parsed.repo),
                url,
                description: i["description"].as_str().map(|s| s.chars().take(300).collect()),
                stars: i["stargazers_count"].as_u64().unwrap_or(0),
                language: i["language"].as_str().map(String::from),
                updated_at: i["pushed_at"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect())
}

/// 「似たものを探す」の、初めの検索語。topics があれば 2 つ、無ければ説明文の英単語を 2 つ。
/// GitHub の検索は、すべての言葉を含むものに絞るので、少なくする（窓で、直せる）
pub fn similar_query(topics: &[String], description: Option<&str>, name: &str) -> String {
    let from_topics: Vec<String> = topics.iter().filter(|t| is_topic(t)).take(2).map(|t| format!("topic:{t}")).collect();
    if !from_topics.is_empty() {
        return from_topics.join(" ");
    }
    const STOP: [&str; 24] = [
        "the", "and", "for", "with", "your", "from", "that", "this", "can", "are", "you", "its", "into", "what",
        "tool", "library", "simple", "fast", "easy", "open", "source", "based", "using", "changes",
    ];
    let mut words: Vec<String> = Vec::new();
    for w in description.unwrap_or("").split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
        let w = w.trim_matches('-').to_ascii_lowercase();
        if w.len() >= 3 && !STOP.contains(&w.as_str()) && w.chars().any(|c| c.is_ascii_alphabetic()) && !words.contains(&w) {
            words.push(w);
        }
        if words.len() == 2 {
            break;
        }
    }
    if words.is_empty() { name.to_string() } else { words.join(" ") }
}

/// monorepo のために、2 階層下（`packages/<name>/pyproject.toml` など）までの設定ファイルを、後ろの優先度で候補にする。
/// 試験・例・依存の置き場は除く。
fn nested_manifest_priority(lower_path: &str) -> Option<u32> {
    const MANIFESTS: [&str; 5] = ["pyproject.toml", "package.json", "cargo.toml", "go.mod", "setup.py"];
    const EXCLUDED_DIRS: [&str; 12] = [
        "node_modules", "vendor", "test", "tests", "example", "examples", "docs", "doc", "fixtures",
        "testdata", ".github", "third_party",
    ];
    let segs: Vec<&str> = lower_path.split('/').collect();
    if segs.len() > 3 {
        return None;
    }
    let (file, dirs) = segs.split_last()?;
    if !MANIFESTS.contains(file) || dirs.iter().any(|d| EXCLUDED_DIRS.contains(d)) {
        return None;
    }
    Some(6)
}

/// 精査で、必ず読む候補にする設定・説明のファイル（プラグインの根の直下の決まった名前だけ。コードは含めない）。
/// - `.mcp.json`: 宣言（`hooks/hooks.json` と同じ順）
/// - `skills/<名前>/SKILL.md`・`commands/<名前>.md`・`agents/<名前>.md`: 説明。ほかの候補（README・マニフェスト・宣言・フックのスクリプト・Dockerfile・LICENSE）の後
///
/// 根の下の別のフォルダ（`plugins/x/skills/…` など、マーケットプレイスの中の個別のプラグイン）や、`commands/` の下の階層は、対象にしない。
/// `lower` は小文字にしたパス。
fn required_read_priority(lower: &str) -> Option<u32> {
    if lower == ".mcp.json" {
        return Some(2);
    }
    let segs: Vec<&str> = lower.split('/').collect();
    match segs.as_slice() {
        ["skills", name, "skill.md"] if !name.is_empty() => Some(7),
        ["commands", name] | ["agents", name] if name.ends_with(".md") && name.len() > ".md".len() => Some(7),
        _ => None,
    }
}

/// 一読の結果の表示用: ファイル一覧（`listing`）にあるのに、読んでいない、精査の必須読みのファイル（`required_read_priority` に当たるもの）。
/// 一覧は、先頭の `max_listing` 件までなので、これより多い可能性がある。一覧の並びのまま
pub fn unread_required_reads(listing: &[String], read: &[FetchedFile]) -> Vec<String> {
    listing
        .iter()
        .filter(|p| required_read_priority(&p.to_ascii_lowercase()).is_some() && !read.iter().any(|f| &f.path == *p))
        .cloned()
        .collect()
}

/// 読む候補の優先度。小さいほど先。候補でなければ `None`。一読（`required_reads` なし）の候補（試験用の短い形）。
#[cfg(test)]
fn priority(path: &str) -> Option<u32> {
    priority_with(path, false)
}

/// `required_reads`（精査）のときは、設定・説明のファイル（`required_read_priority`）も候補にする。一読の候補は、そのまま
fn priority_with(path: &str, required_reads: bool) -> Option<u32> {
    let lower = path.to_ascii_lowercase();
    if required_reads {
        if let Some(p) = required_read_priority(&lower) {
            return Some(p);
        }
    }
    match lower.as_str() {
        ".claude-plugin/plugin.json" | ".claude-plugin/marketplace.json" => return Some(1),
        "hooks/hooks.json" => return Some(2),
        "scripts/install.sh" => return Some(3),
        _ => {}
    }
    // フックが呼ぶスクリプト（`hooks/` の直下のファイル）。hooks.json の次に読む
    if let Some(rest) = lower.strip_prefix("hooks/") {
        if !rest.is_empty() && !rest.contains('/') {
            return Some(3);
        }
    }
    if lower.contains('/') {
        return nested_manifest_priority(&lower);
    }
    if lower.starts_with("readme") {
        return Some(0);
    }
    match lower.as_str() {
        "package.json" | "pyproject.toml" | "cargo.toml" | "go.mod" => Some(1),
        "setup.py" | "setup.cfg" | "gemfile" => Some(2),
        "requirements.txt" | "install.sh" | "install" => Some(3),
        "dockerfile" | "docker-compose.yml" | "docker-compose.yaml" | "compose.yml" | "compose.yaml" => Some(4),
        _ if lower.starts_with("license") || lower.starts_with("copying") => Some(5),
        _ => None,
    }
}

/// ルート直下の、英語・日本語以外の README（`README.zh.md`・`README_ko.md` など）
fn is_other_translation(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains('/') {
        return false;
    }
    let Some(rest) = lower.strip_prefix("readme") else { return false };
    let Some(rest) = rest.strip_prefix(['.', '_', '-']) else { return false };
    // 「言語.拡張子」か「言語-地域.拡張子」の形だけ（README.md や README-dev-notes.md は、翻訳版ではない）
    let Some((stem, ext)) = rest.rsplit_once('.') else { return false };
    if !["md", "rst", "txt"].contains(&ext) {
        return false;
    }
    let mut parts = stem.split(['.', '_', '-']);
    let lang = parts.next().unwrap_or("");
    let region_ok = parts.next().is_none_or(|r| (2..=4).contains(&r.len())) && parts.next().is_none();
    (2..=3).contains(&lang.len()) && region_ok && !["en", "ja", "jp"].contains(&lang)
}

/// 言語の指定に合う、README の名前の「言語の部分」。英語は、原文を読むので、無し
fn readme_lang_codes(tag: &str) -> Vec<String> {
    let lower = tag.to_ascii_lowercase().replace('_', "-");
    let mut parts = lower.split('-');
    let primary = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    if !(2..=3).contains(&primary.len()) || !primary.chars().all(|c| c.is_ascii_lowercase()) || primary == "en" {
        return vec![];
    }
    let codes: Vec<&str> = match primary {
        "ja" => vec!["ja", "jp", "ja-jp"],
        "zh" if rest.iter().any(|r| ["hant", "tw", "hk"].contains(r)) => vec!["zht", "zh-tw", "zh-hant"],
        "zh" => vec!["zh", "zh-cn", "zh-hans"],
        "pt" => vec!["pt", "pt-br", "br"],
        "ko" => vec!["ko", "kr", "ko-kr"],
        p => vec![p],
    };
    codes.into_iter().map(String::from).collect()
}

/// ルート直下の、利用者の言語の README（`README.ja.md`・`README_ja.md`・`README-ja.md`）
fn localized_readme<'a>(entries: &'a [TreeEntry], tag: &str) -> Option<&'a TreeEntry> {
    readme_lang_codes(tag).iter().find_map(|code| {
        entries.iter().find(|e| {
            let lower = e.path.to_ascii_lowercase().replace('_', "-");
            [".", "-"].iter().any(|sep| lower == format!("readme{sep}{code}.md"))
        })
    })
}

/// 評価（LLM）に渡すファイル。README.md があるときは、表示用に取った翻訳版の README を除く
pub fn for_evaluation(files: &[FetchedFile]) -> Vec<FetchedFile> {
    let has_md = files.iter().any(|f| f.path.eq_ignore_ascii_case("readme.md"));
    files
        .iter()
        .filter(|f| {
            let lower = f.path.to_ascii_lowercase();
            !has_md || lower.contains('/') || !lower.starts_with("readme") || lower == "readme.md"
        })
        .cloned()
        .collect()
}

/// 一覧から読む候補を選ぶ。大きすぎるものは `skipped` に理由つきで入れる。
fn select_files(entries: &[TreeEntry], limits: &Limits) -> (Vec<TreeEntry>, Vec<Skipped>, bool) {
    let mut cands: Vec<(u32, &TreeEntry)> = entries
        .iter()
        .filter_map(|e| priority_with(&e.path, limits.required_reads).map(|p| (p, e)))
        .collect();
    // 原文の README があるときは、ほかの言語の翻訳版を読まない（翻訳が多いと、ファイル数の上限を使い切って、原文や設定が読めなくなる）
    let has_main = entries.iter().any(|e| matches!(e.path.to_ascii_lowercase().as_str(), "readme.md" | "readme.rst" | "readme"));
    let before = cands.len();
    // README.md があるときは、README は README.md だけ（翻訳版は、中身が同じ）。
    // 無いとき（README.rst などが原文）は、ほかの言語の翻訳版だけを外す
    let has_md = entries.iter().any(|e| e.path.eq_ignore_ascii_case("readme.md"));
    if has_md {
        cands.retain(|(_, e)| {
            let lower = e.path.to_ascii_lowercase();
            lower.contains('/') || !lower.starts_with("readme") || lower == "readme.md"
        });
    } else if has_main {
        cands.retain(|(_, e)| !is_other_translation(&e.path));
    }
    let mut translations = before - cands.len();
    // 利用者の言語の README は、表示用に足す（ファイル数の上限には数えないので、評価に使うファイルを押し出さない）
    let localized = limits.readme_lang.as_deref().filter(|_| has_md).and_then(|l| localized_readme(entries, l));
    if localized.is_some() {
        translations -= 1;
    }
    cands.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path)));

    let mut chosen = Vec::new();
    let mut skipped = Vec::new();
    let mut truncated = false;
    for (_, e) in cands {
        if e.size > limits.max_file_bytes {
            skipped.push(Skipped {
                path: e.path.clone(),
                reason: crate::tf!("大きすぎる（{} バイト > 上限 {}）", "too large ({} bytes > limit {})", e.size, limits.max_file_bytes),
            });
            truncated = true;
        } else if chosen.len() >= limits.max_files {
            skipped.push(Skipped {
                path: e.path.clone(),
                reason: crate::tf!("ファイル数の上限（{}）", "file count limit ({})", limits.max_files),
            });
            truncated = true;
        } else {
            chosen.push(e.clone());
        }
    }
    if let Some(e) = localized {
        if e.size > limits.max_file_bytes {
            skipped.push(Skipped { path: e.path.clone(), reason: crate::tf!("大きすぎる（{} バイト > 上限 {}）", "too large ({} bytes > limit {})", e.size, limits.max_file_bytes) });
        } else {
            chosen.push(e.clone());
        }
    }
    if translations > 0 {
        skipped.push(Skipped { path: crate::tf!("ほかの README {translations} 件", "{translations} other READMEs"), reason: crate::tr!("原文だけを読みます", "only the original is read").into() });
    }
    (chosen, skipped, truncated)
}

fn parse_json(resp: &HttpResponse, what: &str) -> Result<serde_json::Value> {
    serde_json::from_slice(&resp.body).with_context(|| crate::tf!("{}: JSON を読めませんでした", "{}: could not read JSON", what))
}

struct Head {
    meta: serde_json::Value,
    default_branch: String,
    ref_sha: String,
}

/// リポジトリの情報と、既定のブランチの先頭 commit（要求 2 回）
fn fetch_head(http: &dyn HttpGet, base: &str) -> Result<Head> {
    // 1. リポジトリの情報
    let resp = http.get(base, "application/vnd.github+json", 2_000_000)?;
    check_status(&resp, crate::tr!("リポジトリ情報", "repository information"))?;
    let meta = parse_json(&resp, crate::tr!("リポジトリ情報", "repository information"))?;
    let default_branch = meta["default_branch"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("{}", crate::tr!("既定のブランチを取得できませんでした", "Could not get the default branch")))?
        .to_string();
    // 2. 既定のブランチの先頭 commit の SHA（評価をこの版に固定する）
    let resp = http.get(
        &format!("{}/commits/{}", base, encode_path(&default_branch)),
        "application/vnd.github.sha",
        1_000,
    )?;
    check_status(&resp, crate::tr!("commit の SHA", "commit SHA"))?;
    let ref_sha = String::from_utf8_lossy(&resp.body).trim().to_string();
    if !is_hex_sha(&ref_sha) {
        bail!("{}", crate::tf!("commit の SHA の形が不正です: '{}'", "Unexpected commit SHA: '{}'", ref_sha));
    }
    Ok(Head { meta, default_branch, ref_sha })
}

/// 既定のブランチの先頭 commit だけを調べる（保存済みの取得が、今も最新かを確かめる）
pub fn head_sha(http: &dyn HttpGet, repo: &RepoRef) -> Result<String> {
    Ok(fetch_head(http, &format!("{}repos/{}/{}", API_PREFIX, repo.owner, repo.repo))?.ref_sha)
}

pub fn fetch_repo(http: &dyn HttpGet, repo: &RepoRef, limits: &Limits) -> Result<FetchResult> {
    let base = format!("{}repos/{}/{}", API_PREFIX, repo.owner, repo.repo);

    let Head { meta, default_branch, ref_sha } = fetch_head(http, &base)?;
    let description = meta["description"].as_str().map(|s| s.to_string());
    let license = meta["license"]["spdx_id"].as_str().map(|s| s.to_string());
    let topics: Vec<String> = meta["topics"]
        .as_array()
        .map(|a| a.iter().filter_map(|t| t.as_str()).filter(|t| is_topic(t)).map(String::from).take(20).collect())
        .unwrap_or_default();

    // 3. ファイル一覧（再帰）
    let resp = http.get(
        &format!("{}/git/trees/{}?recursive=1", base, ref_sha),
        "application/vnd.github+json",
        8_000_000,
    )?;
    check_status(&resp, crate::tr!("ファイル一覧", "file list"))?;
    let tree = parse_json(&resp, crate::tr!("ファイル一覧", "file list"))?;
    let tree_truncated = tree["truncated"].as_bool().unwrap_or(false);
    let mut entries = Vec::new();
    if let Some(arr) = tree["tree"].as_array() {
        for t in arr {
            if t["type"].as_str() != Some("blob") {
                continue;
            }
            let Some(path) = t["path"].as_str() else { continue };
            // 取得に使うパスなので、疑わしいものは候補から外す
            if path.is_empty() || path.split('/').any(|seg| seg == ".." || seg == "." || seg.is_empty()) {
                continue;
            }
            entries.push(TreeEntry {
                path: path.to_string(),
                size: t["size"].as_u64().unwrap_or(0),
            });
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let listing_total = entries.len();
    let listing: Vec<String> = entries.iter().take(limits.max_listing).map(|e| e.path.clone()).collect();

    // 4. 読む候補を選ぶ
    let (chosen, mut skipped, mut truncated) = select_files(&entries, limits);

    // 5. 中身を取る（合計の上限・テキストでないものは捨てる）
    let mut files = Vec::new();
    let mut total: u64 = 0;
    let mut incomplete = false;
    for e in chosen {
        if total + e.size > limits.max_total_bytes {
            skipped.push(Skipped {
                path: e.path,
                reason: crate::tf!("合計の上限（{} バイト）", "total size limit ({} bytes)", limits.max_total_bytes),
            });
            truncated = true;
            continue;
        }
        let resp = http.get(
            &format!("{}/contents/{}?ref={}", base, encode_path(&e.path), ref_sha),
            "application/vnd.github.raw+json",
            limits.max_file_bytes,
        )?;
        if let Err(err) = check_status(&resp, &crate::tf!("ファイル {}", "file {}", e.path)) {
            skipped.push(Skipped {
                path: e.path,
                reason: err.to_string(),
            });
            incomplete = true;
            continue;
        }
        if resp.body.contains(&0u8) {
            skipped.push(Skipped {
                path: e.path,
                reason: crate::tr!("テキストでない（NUL を含む）", "not text (contains NUL)").to_string(),
            });
            continue;
        }
        let Ok(content) = String::from_utf8(resp.body) else {
            skipped.push(Skipped {
                path: e.path,
                reason: crate::tr!("UTF-8 ではない", "not UTF-8").to_string(),
            });
            continue;
        };
        let bytes = content.len() as u64;
        total += bytes;
        files.push(FetchedFile {
            path: e.path,
            bytes,
            content,
        });
    }

    Ok(FetchResult {
        topics,
        owner: repo.owner.clone(),
        repo: repo.repo.clone(),
        default_branch,
        ref_sha,
        description,
        license,
        tree_truncated,
        truncated,
        incomplete,
        files,
        skipped,
        listing,
        listing_total,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    /// URL → (status, body) の表で答える偽の HTTP。呼ばれた URL を記録する。
    pub struct FakeHttp {
        pub routes: HashMap<String, (u16, Vec<u8>)>,
        pub calls: Mutex<Vec<String>>,
    }

    impl HttpGet for FakeHttp {
        fn get(&self, url: &str, _accept: &str, _max: u64) -> Result<HttpResponse> {
            self.calls.lock().unwrap().push(url.to_string());
            match self.routes.get(url) {
                Some((s, b)) => Ok(HttpResponse { status: *s, body: b.clone() }),
                None => Ok(HttpResponse { status: 404, body: Vec::new() }),
            }
        }
    }

    pub fn fake_repo() -> (FakeHttp, RepoRef) {
        let base = "https://api.github.com/repos/o/r";
        let mut routes: HashMap<String, (u16, Vec<u8>)> = HashMap::new();
        routes.insert(
            base.to_string(),
            (200, br#"{"default_branch":"main","description":"demo","license":{"spdx_id":"MIT"}}"#.to_vec()),
        );
        routes.insert(format!("{}/commits/main", base), (200, SHA.as_bytes().to_vec()));
        let tree = r#"{"truncated":false,"tree":[
            {"path":"README.md","type":"blob","size":20},
            {"path":"pyproject.toml","type":"blob","size":30},
            {"path":"LICENSE","type":"blob","size":10},
            {"path":"big.txt","type":"blob","size":999999},
            {"path":"src","type":"tree"},
            {"path":"src/a.py","type":"blob","size":5},
            {"path":"image.png","type":"blob","size":50},
            {"path":"hooks/hooks.json","type":"blob","size":12},
            {"path":"../evil","type":"blob","size":1}
        ]}"#;
        routes.insert(
            format!("{}/git/trees/{}?recursive=1", base, SHA),
            (200, tree.as_bytes().to_vec()),
        );
        for (p, body) in [
            ("README.md", "# demo\nhello"),
            ("pyproject.toml", "[project]\nname='demo'"),
            ("LICENSE", "MIT"),
            ("hooks/hooks.json", "{\"hooks\":{}}"),
        ] {
            routes.insert(
                format!("{}/contents/{}?ref={}", base, p, SHA),
                (200, body.as_bytes().to_vec()),
            );
        }
        (
            FakeHttp { routes, calls: Mutex::new(Vec::new()) },
            RepoRef { owner: "o".into(), repo: "r".into() },
        )
    }

    #[test]
    fn the_users_language_readme_is_fetched_for_display_but_not_evaluated() {
        let entry = |p: &str| TreeEntry { path: p.into(), size: 10 };
        let entries: Vec<TreeEntry> = ["README.md", "README.ja.md", "README_ko.md", "README.zh.md", "README.zht.md", "package.json"].map(entry).into();
        let pick = |lang: &str| {
            let limits = Limits { readme_lang: Some(lang.into()), max_files: 2, ..Limits::default() };
            select_files(&entries, &limits).0.into_iter().map(|e| e.path).collect::<Vec<_>>()
        };
        assert_eq!(pick("ja-JP"), ["README.md", "package.json", "README.ja.md"], "上限に数えない");
        assert_eq!(pick("ko-KR")[2], "README_ko.md");
        assert_eq!(pick("zh-Hant-TW")[2], "README.zht.md");
        assert_eq!(pick("zh-Hans-CN")[2], "README.zh.md");
        for none in ["en-US", "fr-FR", "", "../x"] {
            assert_eq!(pick(none), ["README.md", "package.json"], "{none}");
        }
        let file = |p: &str| FetchedFile { path: p.into(), bytes: 1, content: "x".into() };
        let eval: Vec<String> = for_evaluation(&[file("README.md"), file("README.ja.md"), file("package.json")]).into_iter().map(|f| f.path).collect();
        assert_eq!(eval, ["README.md", "package.json"]);
        assert_eq!(for_evaluation(&[file("README.ja.md")]).len(), 1, "原文が無ければ、そのまま渡す");
    }

    #[test]
    fn translated_readmes_do_not_crowd_out_the_original() {
        let entry = |p: &str| TreeEntry { path: p.into(), size: 10 };
        let mut names = vec!["README.md".to_string(), "README.ja.md".into(), "package.json".into()];
        names.extend(["ar", "bn", "br", "bs", "da", "de", "es", "fr", "gr", "it", "ko", "no", "pl", "ru", "th", "tr", "uk", "vi", "zh", "zht"].map(|l| format!("README.{l}.md")));
        let entries: Vec<TreeEntry> = names.iter().map(|n| entry(n)).collect();
        let (chosen, skipped, truncated) = select_files(&entries, &Limits::default());
        let paths: Vec<&str> = chosen.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["README.md", "package.json"]);
        assert!(!truncated);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].path, "ほかの README 21 件");
        // README.md があれば、en などの別名も読まない
        let with_md = [entry("README.md"), entry("README.ja.md"), entry("README.en.md"), entry("README_ja.md"), entry("README-dev.md")];
        let picked: Vec<String> = select_files(&with_md, &Limits::default()).0.into_iter().map(|e| e.path).collect();
        assert_eq!(picked, ["README.md"]);
        // 原文が無ければ、ある言語を読む
        let only = [entry("README.zh.md")];
        assert_eq!(select_files(&only, &Limits::default()).0.len(), 1);
        assert!(!is_other_translation("README.md") && !is_other_translation("README") && !is_other_translation("readme-dev-notes.md"));
    }

    #[test]
    fn fetches_only_candidate_files_and_pins_sha() {
        let (http, repo) = fake_repo();
        let r = fetch_repo(&http, &repo, &Limits::default()).unwrap();
        assert_eq!(r.ref_sha, SHA);
        assert_eq!(r.default_branch, "main");
        assert_eq!(r.license.as_deref(), Some("MIT"));
        let paths: Vec<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["README.md", "pyproject.toml", "hooks/hooks.json", "LICENSE"]);
        // 候補でないもの（src/a.py・image.png）は取りに行かない
        let calls = http.calls.lock().unwrap();
        assert!(!calls.iter().any(|u| u.contains("src/a.py") || u.contains("image.png")));
        // ".." を含むパスは一覧にも出さない
        assert!(!r.listing.iter().any(|p| p.contains("..")));
        assert_eq!(r.listing_total, 7);
    }

    #[test]
    fn oversize_candidates_are_skipped_with_reason() {
        let (http, repo) = fake_repo();
        let limits = Limits { max_file_bytes: 25, ..Limits::default() };
        let r = fetch_repo(&http, &repo, &limits).unwrap();
        assert!(r.truncated);
        assert!(r.skipped.iter().any(|s| s.path == "pyproject.toml" && s.reason.contains("大きすぎる")));
        assert!(r.files.iter().any(|f| f.path == "README.md"));
    }

    #[test]
    fn file_count_and_total_limits_mark_truncated() {
        let (http, repo) = fake_repo();
        let r = fetch_repo(&http, &repo, &Limits { max_files: 2, ..Limits::default() }).unwrap();
        assert_eq!(r.files.len(), 2);
        assert!(r.truncated);
        assert!(r.skipped.iter().any(|s| s.reason.contains("ファイル数の上限")));

        let (http, repo) = fake_repo();
        let r = fetch_repo(&http, &repo, &Limits { max_total_bytes: 40, ..Limits::default() }).unwrap();
        assert!(r.truncated);
        assert!(r.skipped.iter().any(|s| s.reason.contains("合計の上限")));
    }

    #[test]
    fn missing_repo_and_rate_limit_have_clear_errors() {
        let (mut http, repo) = fake_repo();
        http.routes.clear();
        let e = fetch_repo(&http, &repo, &Limits::default()).unwrap_err().to_string();
        assert!(e.contains("見つかりません"), "{e}");

        http.routes.insert(
            "https://api.github.com/repos/o/r".to_string(),
            (403, b"{}".to_vec()),
        );
        let e = fetch_repo(&http, &repo, &Limits::default()).unwrap_err().to_string();
        assert!(e.contains("回数上限"), "{e}");
    }

    #[test]
    fn bad_sha_is_rejected() {
        let (mut http, repo) = fake_repo();
        http.routes.insert(
            "https://api.github.com/repos/o/r/commits/main".to_string(),
            (200, b"not-a-sha".to_vec()),
        );
        assert!(fetch_repo(&http, &repo, &Limits::default()).is_err());
    }

    #[test]
    fn non_text_files_are_skipped() {
        let (mut http, repo) = fake_repo();
        http.routes.insert(
            format!("https://api.github.com/repos/o/r/contents/LICENSE?ref={}", SHA),
            (200, vec![0x41, 0x00, 0x42]),
        );
        let r = fetch_repo(&http, &repo, &Limits::default()).unwrap();
        assert!(r.skipped.iter().any(|s| s.path == "LICENSE" && s.reason.contains("NUL")));
        assert!(!r.files.iter().any(|f| f.path == "LICENSE"));
    }

    #[test]
    fn priority_orders_readme_first_and_ignores_nested_files() {
        assert_eq!(priority("README.md"), Some(0));
        assert_eq!(priority("readme.rst"), Some(0));
        assert_eq!(priority("docs/README.md"), None);
        assert_eq!(priority(".claude-plugin/plugin.json"), Some(1));
        assert_eq!(priority("src/main.rs"), None);
    }

    /// 精査の必須読み: 設定・説明のファイルだけを、根の決まった名前で拾う。一読では、拾わない
    #[test]
    fn required_reads_pick_only_named_config_and_description_files_at_the_root() {
        for (path, want) in [
            (".mcp.json", Some(2)),
            ("skills/a/SKILL.md", Some(7)),
            ("Skills/A/skill.md", Some(7)),
            ("commands/x.md", Some(7)),
            ("agents/x.md", Some(7)),
        ] {
            assert_eq!(priority_with(path, true), want, "{path}");
        }
        for path in [
            "skills/SKILL.md", "skills/a/b/SKILL.md", "skills/a/notes.md", "docs/skills/a/SKILL.md", "plugins/x/skills/a/SKILL.md",
            "commands/sub/x.md", "commands/x.sh", "commands/.md", "agents/x.json", "src/.mcp.json", "bin/run", "src/main.rs", "tests/skills/a/SKILL.md",
        ] {
            assert_eq!(priority_with(path, true), None, "{path} は、必須読みの対象ではない");
        }
        // 一読: 足さない（今までの候補だけ）
        for path in [".mcp.json", "skills/a/SKILL.md", "commands/x.md", "agents/x.md"] {
            assert_eq!(priority_with(path, false), None, "{path}");
        }
        // 一読の候補は、精査でも、同じ優先度
        for path in ["README.md", ".claude-plugin/plugin.json", "hooks/hooks.json", "hooks/session-start", "package.json", "LICENSE", "packages/x/package.json"] {
            assert_eq!(priority_with(path, true), priority(path), "{path}");
        }
    }

    #[test]
    fn depth2_limits_differ_from_depth1_only_in_file_count_and_required_reads() {
        let d1 = Limits::default();
        let d2 = Limits::depth2();
        assert_eq!((d1.max_files, d1.required_reads), (12, false));
        assert_eq!((d2.max_files, d2.required_reads), (40, true));
        assert_eq!((d2.max_file_bytes, d2.max_total_bytes), (d1.max_file_bytes, d1.max_total_bytes));
        assert_eq!(d2.max_listing, d1.max_listing);
    }

    /// 精査: 上限（40 件）を超えた分は、読まずに、名前と理由つきで残る。README・マニフェスト・宣言・フックのスクリプトが先で、説明のファイルは後
    #[test]
    fn depth2_selects_required_reads_after_the_core_files_and_reports_what_it_did_not_read() {
        let entry = |p: &str| TreeEntry { path: p.into(), size: 10 };
        let mut entries = vec![
            entry("README.md"), entry(".claude-plugin/plugin.json"), entry(".mcp.json"), entry("hooks/hooks.json"), entry("hooks/s.sh"),
            entry("commands/c.md"), entry("agents/a.md"), entry("src/x.py"), entry("bin/run"),
        ];
        entries.extend((0..45).map(|i| entry(&format!("skills/s{i:02}/SKILL.md"))));
        let (chosen, skipped, truncated) = select_files(&entries, &Limits::depth2());
        let paths: Vec<&str> = chosen.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(chosen.len(), 40);
        assert_eq!(&paths[..5], ["README.md", ".claude-plugin/plugin.json", ".mcp.json", "hooks/hooks.json", "hooks/s.sh"], "核になるものが先");
        assert_eq!(&paths[5..7], ["agents/a.md", "commands/c.md"]);
        assert!(!paths.contains(&"src/x.py") && !paths.contains(&"bin/run"), "コードは読まない");
        assert!(truncated);
        let skipped_paths: Vec<&str> = skipped.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(skipped_paths.len(), 12, "{skipped_paths:?}");
        assert_eq!(skipped_paths.first().copied(), Some("skills/s33/SKILL.md"));
        assert_eq!(skipped_paths.last().copied(), Some("skills/s44/SKILL.md"));
        assert!(skipped.iter().all(|s| s.reason.contains("40")), "上限の件数を理由に書く: {:?}", skipped[0].reason);
        // 一読の上限では、説明のファイルは、候補にならない
        let (c1, s1, t1) = select_files(&entries, &Limits::default());
        let p1: Vec<&str> = c1.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(p1, ["README.md", ".claude-plugin/plugin.json", "hooks/hooks.json", "hooks/s.sh"]);
        assert!(s1.is_empty() && !t1);
    }

    /// 精査の取得: 説明のファイルは取りに行き、コードは取りに行かない。一読では、どちらも取りに行かない
    #[test]
    fn depth2_fetch_reads_description_files_but_never_code() {
        let (mut http, repo) = fake_repo();
        let base = "https://api.github.com/repos/o/r";
        let tree = r#"{"truncated":false,"tree":[
            {"path":"README.md","type":"blob","size":20},
            {"path":".mcp.json","type":"blob","size":30},
            {"path":"skills/a/SKILL.md","type":"blob","size":12},
            {"path":"commands/c.md","type":"blob","size":12},
            {"path":"agents/g.md","type":"blob","size":12},
            {"path":"plugins/x/skills/b/SKILL.md","type":"blob","size":12},
            {"path":"src/a.py","type":"blob","size":5},
            {"path":"bin/run","type":"blob","size":5},
            {"path":"skills/../evil/SKILL.md","type":"blob","size":1}
        ]}"#;
        http.routes.insert(format!("{}/git/trees/{}?recursive=1", base, SHA), (200, tree.as_bytes().to_vec()));
        for (path, body) in [
            ("README.md", "# r"), (".mcp.json", "{\"mcpServers\":{}}"), ("skills/a/SKILL.md", "---\nname: a\n---"),
            ("commands/c.md", "do c"), ("agents/g.md", "agent g"),
        ] {
            http.routes.insert(format!("{}/contents/{}?ref={}", base, path, SHA), (200, body.as_bytes().to_vec()));
        }
        let r = fetch_repo(&http, &repo, &Limits::depth2()).unwrap();
        let paths: Vec<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["README.md", ".mcp.json", "agents/g.md", "commands/c.md", "skills/a/SKILL.md"]);
        assert!(!r.truncated && r.skipped.is_empty());
        {
            let calls = http.calls.lock().unwrap();
            for no in ["src/a.py", "bin/run", "plugins/x", "evil"] {
                assert!(!calls.iter().any(|u| u.contains(no)), "{no} は取りに行かない");
            }
        }
        // 一読: README だけ（説明のファイルは取りに行かない）
        http.calls.lock().unwrap().clear();
        let r1 = fetch_repo(&http, &repo, &Limits::default()).unwrap();
        assert_eq!(r1.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["README.md"]);
        assert!(!http.calls.lock().unwrap().iter().any(|u| u.contains("SKILL.md") || u.contains(".mcp.json") || u.contains("commands/")));
    }

    #[test]
    fn hooks_directory_files_are_candidates_and_get_fetched() {
        assert_eq!(priority("hooks/session-start"), Some(3));
        assert_eq!(priority("hooks/run-hook.cmd"), Some(3));
        assert_eq!(priority("hooks/hooks.json"), Some(2), "hooks.json が先");
        assert_eq!(priority("hooks/sub/x.sh"), None);
        assert_eq!(priority("src/hooks/x.sh"), None);

        let (mut http, repo) = fake_repo();
        let base = "https://api.github.com/repos/o/r";
        let tree = r#"{"truncated":false,"tree":[
            {"path":"README.md","type":"blob","size":20},
            {"path":"hooks/hooks.json","type":"blob","size":12},
            {"path":"hooks/session-start","type":"blob","size":30}
        ]}"#;
        http.routes.insert(format!("{}/git/trees/{}?recursive=1", base, SHA), (200, tree.as_bytes().to_vec()));
        http.routes.insert(
            format!("{}/contents/hooks/session-start?ref={}", base, SHA),
            (200, b"#!/usr/bin/env bash\necho hi".to_vec()),
        );
        let r = fetch_repo(&http, &repo, &Limits::default()).unwrap();
        let paths: Vec<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["README.md", "hooks/hooks.json", "hooks/session-start"]);
    }

    #[test]
    fn monorepo_manifests_two_levels_down_are_candidates_but_vendored_ones_are_not() {
        assert_eq!(priority("packages/markitdown/pyproject.toml"), Some(6));
        assert_eq!(priority("Packages/App/package.json"), Some(6));
        assert_eq!(priority("tool/Cargo.toml"), Some(6));
        // 深すぎる・試験や依存の置き場・設定ファイルでないものは、候補にしない
        assert_eq!(priority("a/b/c/pyproject.toml"), None);
        assert_eq!(priority("tests/pyproject.toml"), None);
        assert_eq!(priority("node_modules/x/package.json"), None);
        assert_eq!(priority("examples/demo/package.json"), None);
        assert_eq!(priority("packages/markitdown/README.md"), None);
        // ルートの設定ファイルが先
        assert!(priority("pyproject.toml") < priority("packages/x/pyproject.toml"));
    }

    #[test]
    fn encode_path_keeps_slash_and_escapes_others() {
        assert_eq!(encode_path("a b/c#d"), "a%20b/c%23d");
        assert_eq!(encode_path("日"), "%E6%97%A5");
    }

    #[test]
    fn curl_refuses_foreign_hosts() {
        let r = CurlGet.get("https://example.com/", "x", 10);
        assert!(r.is_err());
    }
}
