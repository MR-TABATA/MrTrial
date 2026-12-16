//! 見本データで、実際に動かす（仕様: sample-run）。
//! - 使用例のコマンド（評価が README から引用つきで拾ったもの）の、入力を見本に、出力先を作業フォルダに差し替える
//! - 本人の Mac のファイルは渡さない。渡すのは、見本の複製（読み取り専用）と、空の出力フォルダだけ
//! - 出力フォルダの中身は、**信用しない**。コンテナを消したあとで、普通のファイルで、決まった種類のものだけを、結果フォルダへ写す

use super::eval::{Evaluation, UsageExample};
use super::github::FetchedFile;
use super::plan::{tokenize, PlanEntry, Status};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const IN_DIR: &str = "/trial/in";
pub const OUT_DIR: &str = "/trial/out";

/// 使用例を拾うようになった、評価の版
const SINCE_SCHEMA: i64 = 3;
/// 写すファイルの種類。実行できるもの・アプリが解釈して動くもの（svg・html を含む）は、入れない
const ALLOWED_EXT: &[&str] = &["txt", "md", "json", "csv", "png", "jpg", "jpeg", "gif", "pdf"];
/// 上限（初期値・未計測）
const MAX_FILES: usize = 100;
const MAX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Pdf,
    Image,
    Csv,
    Text,
}

impl InputKind {
    pub fn parse(s: &str) -> Option<InputKind> {
        match s {
            "pdf" => Some(InputKind::Pdf),
            "image" => Some(InputKind::Image),
            "csv" => Some(InputKind::Csv),
            "text" => Some(InputKind::Text),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            InputKind::Pdf => "pdf",
            InputKind::Image => "image",
            InputKind::Csv => "csv",
            InputKind::Text => "text",
        }
    }
    pub fn file_name(self) -> &'static str {
        match self {
            InputKind::Pdf => "sample.pdf",
            InputKind::Image => "sample.png",
            InputKind::Csv => "sample.csv",
            InputKind::Text => "sample.txt",
        }
    }
    pub fn bytes(self) -> &'static [u8] {
        match self {
            InputKind::Pdf => include_bytes!("../../samples/sample.pdf"),
            InputKind::Image => include_bytes!("../../samples/sample.png"),
            InputKind::Csv => include_bytes!("../../samples/sample.csv"),
            InputKind::Text => include_bytes!("../../samples/sample.txt"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SamplePlan {
    /// インストールに使う候補の番号
    pub install_index: usize,
    pub kind: InputKind,
    /// 差し替えたあとの使用例
    pub argv: Vec<String>,
    /// `--help` を試す形
    pub help: Vec<String>,
    /// 読み込みを試すパッケージ名（分からなければ None）
    pub dist: Option<String>,
}

/// pip の形のインストールか（`uv tool install` は、入る場所が違うので、含めない。
/// 手元の中身が要る形（`-e`・`-r`・`.`）も、コンテナには何も無いので、含めない）
fn is_pip_install(e: &PlanEntry) -> bool {
    let Some(a) = &e.argv else { return false };
    let a: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
    matches!(e.status, Status::Runnable | Status::Caution)
        && matches!(a.as_slice(), ["pip" | "pip3", "install", ..] | ["python" | "python3", "-m", "pip", "install", ..] | ["uv", "pip", "install", ..])
        && !a.iter().any(|t| matches!(*t, "-e" | "--editable" | "-r" | "--requirement") || *t == "." || t.starts_with("./") || t.starts_with(".["))
}

fn same_name(a: &str, b: &str) -> bool {
    let k = |s: &str| s.to_lowercase().replace(['_', '.'], "-");
    k(a) == k(b)
}

/// 使用例のコマンドに合う入れ方を選ぶ。README の最初の pip の行は、準備用（`pip install torch` など）のことがある。
/// 名前の合うものが無いときは、入れ方が 1 通りのパッケージだけなら、それ（コマンド名が違う道具がある）
fn install_for<'a>(installs: &[&'a PlanEntry], argv: &[String]) -> Option<&'a PlanEntry> {
    let program = match argv {
        [p, m, name, ..] if p.starts_with("python") && m == "-m" => name.split('.').next().unwrap_or(name),
        _ => argv[0].as_str(),
    };
    let dist = |e: &PlanEntry| e.argv.as_deref().and_then(dist_name);
    if let Some(e) = installs.iter().find(|e| dist(e).is_some_and(|d| same_name(&d, program))) {
        return Some(e);
    }
    let first = installs.first()?;
    installs.iter().all(|e| dist(e) == dist(first)).then_some(*first)
}

/// `pkg[extra]>=1.0` → `pkg`。URL やローカルの指定は None
fn dist_name(argv: &[String]) -> Option<String> {
    let after = argv.iter().position(|a| a == "install")? + 1;
    let spec = argv[after..].iter().find(|a| !a.starts_with('-'))?;
    if spec.contains("://") || spec.starts_with('.') || spec.starts_with("git+") {
        return None;
    }
    let name: String = spec.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
    (!name.is_empty()).then_some(name)
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 使用例 1 つを、実行できる形にする。できなければ、理由
fn usage_argv(u: &UsageExample, files: &[FetchedFile]) -> Result<(InputKind, Vec<String>), String> {
    let Some(file) = files.iter().find(|f| f.path == u.source) else {
        return Err(crate::tr!("使用例の出どころのファイルが、取得した中に無い", "The file the usage example comes from was not fetched").into());
    };
    // 対象は、ルート直下の README の使用例だけ（文書や台本の中の例は、使い方として確かめられていない）
    if file.path.contains('/') || !file.path.to_ascii_lowercase().starts_with("readme") {
        return Err(crate::tf!("使用例が README に無い（{} にある）", "The usage example is not in the README (it is in {})", file.path));
    }
    let body = norm(&file.content);
    if norm(&u.quote).is_empty() || !body.contains(&norm(&u.quote)) || !body.contains(&norm(&u.command)) {
        return Err(crate::tr!("使用例が、取得した本文に、そのまま見つからない", "The usage example does not appear as is in the fetched text").into());
    }
    if u.needs_api_key {
        return Err(crate::tr!("API キーが要る（キーは、コンテナに渡さない）", "Needs an API key (keys are not passed into the container)").into());
    }
    if u.needs_gpu {
        return Err(crate::tr!("GPU が要る（コンテナでは、使えない想定）", "Needs a GPU (assumed unavailable in the container)").into());
    }
    let Some(kind) = InputKind::parse(&u.input_kind) else {
        return Err(crate::tf!("用意できる見本が無い種類の入力（{}）", "No sample for this kind of input ({})", u.input_kind));
    };
    let mut argv = tokenize(&u.command).map_err(|why| crate::tf!("シェルを通さない単純な 1 コマンドではない: {}", "Not a single simple command without a shell: {}", why))?;
    let prog = argv[0].as_str();
    if prog.contains('/') || prog.contains('=') || prog.starts_with('-')
        || ["sudo", "su", "doas", "rm", "dd", "sh", "bash", "zsh", "fish", "dash", "eval", "exec", "source", "curl", "wget", "pip", "pip3", "uv", "npm", "npx", "git", "docker", "ssh", "node", "ruby", "perl"].contains(&prog)
    {
        return Err(crate::tf!("使用例が、{} で始まる（対象は、入れた CLI を呼ぶ形）", "The usage example starts with {} (only calls to the installed CLI are handled)", prog));
    }
    // 手元の台本（`python convert.py`）は、コンテナに無い。入れたモジュールを呼ぶ `-m` の形だけ
    if prog.starts_with("python") && argv.get(1).map(String::as_str) != Some("-m") {
        return Err(crate::tr!("使用例が、手元の台本を python で動かす形（コンテナには、入れたパッケージしか無い。`python -m` の形だけが対象）", "The usage example runs a local script with python (the container only has the installed package; only `python -m` is handled)").into());
    }
    let find = |token: &str, argv: &[String]| argv.iter().enumerate().skip(1).find(|(_, a)| *a == token).map(|(i, _)| i);
    let Some(input_at) = find(&u.input, &argv) else {
        return Err(crate::tr!("使用例の中の、入力ファイルの指定が分からない（ファイルを 1 つ受け取る形だけが対象）", "Could not tell which argument is the input file (only commands taking one file are handled)").into());
    };
    if !u.output.is_empty() {
        let Some(out_at) = find(&u.output, &argv).filter(|i| *i != input_at) else {
            return Err(crate::tr!("使用例の中の、出力先の指定が分からない", "Could not tell which argument is the output").into());
        };
        let base = u.output.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        let base = if base.is_empty() || base == "." || base == ".." { "output" } else { base };
        argv[out_at] = format!("{}/{}", OUT_DIR, base);
    }
    argv[input_at] = format!("{}/{}", IN_DIR, kind.file_name());
    Ok((kind, argv))
}

/// この評価で、見本を使って動かせるか。動かせないときは、理由
pub fn sample_plan(ev: &Evaluation, schema_version: i64, files: &[FetchedFile], plan: &[PlanEntry]) -> Result<SamplePlan, String> {
    if schema_version < SINCE_SCHEMA {
        return Err(crate::tr!("古い版の評価には、使用例が無い。再評価すると、調べられます", "This older evaluation has no usage example. Re-evaluate to check").into());
    }
    let installs: Vec<&PlanEntry> = plan.iter().filter(|e| is_pip_install(e)).collect();
    if installs.is_empty() {
        return Err(crate::tr!("対象外（今は、pip で入れる Python の CLI だけ）", "Not handled (only Python CLIs installed with pip, for now)").into());
    }
    let mut why = None;
    for u in &ev.usage {
        match usage_argv(u, files) {
            Ok((kind, argv)) => {
                let Some(install) = install_for(&installs, &argv) else {
                    why = why.or_else(|| Some(crate::tf!("どの入れ方で {} が入るのか、分からない", "Could not tell which install command provides {}", argv[0])));
                    continue;
                };
                let help = match argv.as_slice() {
                    [p, m, name, ..] if p.starts_with("python") && m == "-m" => vec![p.clone(), m.clone(), name.clone(), "--help".into()],
                    _ => vec![argv[0].clone(), "--help".into()],
                };
                return Ok(SamplePlan { install_index: install.index, kind, argv, help, dist: install.argv.as_deref().and_then(dist_name) });
            }
            Err(e) => why = why.or(Some(e)),
        }
    }
    Err(why.unwrap_or_else(|| crate::tr!("README に、ファイルを 1 つ処理する使用例が無い", "The README has no usage example that processes one file").into()))
}

/// 入れたパッケージを読み込んでみるコマンド（名前は、入れたパッケージの情報から調べる）
pub fn import_check(dist: &str) -> Vec<String> {
    const CODE: &str = "import sys,re,importlib,importlib.metadata as m; k=lambda s: re.sub('[-_.]+','-',s).lower(); n=[x for x,d in m.packages_distributions().items() if k(sys.argv[1]) in map(k,d) and not x.startswith('_')]; [importlib.import_module(x) for x in n]; print('imported:', n)";
    vec!["python".into(), "-c".into(), CODE.into(), dist.into()]
}

/// 実行 1 回分のフォルダ
#[derive(Debug, Clone)]
pub struct SampleDirs {
    pub base: PathBuf,
    pub input: PathBuf,
    pub work: PathBuf,
    pub results: PathBuf,
}

impl SampleDirs {
    /// `<root>/<実行番号>/` を作り、見本の複製を置く
    pub fn create(root: &Path, run_id: i64, kind: InputKind) -> Result<SampleDirs> {
        let base = root.join(run_id.to_string());
        let d = SampleDirs { input: base.join("in"), work: base.join("work"), results: base.join("results"), base };
        if d.base.exists() {
            std::fs::remove_dir_all(&d.base)?;
        }
        for p in [&d.input, &d.work, &d.results] {
            std::fs::create_dir_all(p).with_context(|| p.display().to_string())?;
        }
        std::fs::write(d.input.join(kind.file_name()), kind.bytes())?;
        Ok(d)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResultFile {
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SampleRecord {
    pub input_kind: String,
    pub dir: String,
    pub files: Vec<ResultFile>,
    /// 写さなかったもの（リンク・対象外の種類・大きすぎるもの）
    pub skipped: Vec<String>,
    /// 出力を写せなかった理由（このときの空の一覧は、「何もできなかった」ではない）
    #[serde(default)]
    pub copy_error: Option<String>,
}

fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_control() || matches!(c, '/' | ':' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '_' } else { c }).collect();
    let n = if n.starts_with('.') { format!("_{}", n) } else { n };
    n.chars().take(120).collect()
}

/// 作業フォルダ（コンテナが書いた場所。**信用しない**）から、安全なものだけを結果フォルダへ写す。
/// リンクは辿らない。写したファイルは、実行権限なし。**コンテナが消えたあとに呼ぶ**（書き換えと競合しないように）
pub fn collect_results(work: &Path, results: &Path) -> Result<(Vec<ResultFile>, Vec<String>)> {
    collect_results_detail(work, results).map(|(files, skipped, _)| (files, skipped))
}

/// `collect_results` に加えて、**読めなかったもの**（権限・読み取りの失敗）の名前も返す（`skipped` にも、理由つきで入っている）。
/// 読めなかったものがあるときは、作業フォルダを消すと取り出せなくなるので、呼び出し側は、消さずに残す
pub fn collect_results_detail(work: &Path, results: &Path) -> Result<(Vec<ResultFile>, Vec<String>, Vec<String>)> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let (mut files, mut skipped, mut lost) = (Vec::new(), Vec::new(), Vec::<String>::new());
    let mut todo = vec![(work.to_path_buf(), String::new(), 0usize)];
    // コンテナの中のプログラムが、読めない権限のファイルやフォルダを作ることがある。そのときは、そのものだけを飛ばして、
    // 名前と理由を残す（全体を止めると、すでに写したファイルの一覧も捨てることになる）。作業フォルダ自体が読めないときだけ、失敗にする
    let unreadable = |skipped: &mut Vec<String>, lost: &mut Vec<String>, shown: &str, e: &std::io::Error| {
        if skipped.len() < MAX_FILES {
            skipped.push(crate::tf!("{}（読めませんでした: {}）", "{} (could not be read: {})", shown, e));
        }
        if lost.len() < MAX_FILES {
            lost.push(shown.to_string());
        }
    };
    while let Some((dir, prefix, depth)) = todo.pop() {
        let listed = std::fs::read_dir(&dir).and_then(|r| r.collect::<std::io::Result<Vec<_>>>());
        let mut entries = match listed {
            Ok(v) => v,
            Err(e) if depth > 0 => {
                unreadable(&mut skipped, &mut lost, prefix.trim_end_matches('_'), &e);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let shown = safe_name(&format!("{}{}", prefix, e.file_name().to_string_lossy()));
            let meta = match std::fs::symlink_metadata(e.path()) {
                Ok(m) => m,
                Err(err) => {
                    unreadable(&mut skipped, &mut lost, &shown, &err);
                    continue;
                }
            };
            if meta.is_dir() && depth < MAX_DEPTH {
                todo.push((e.path(), format!("{}_", shown), depth + 1));
                continue;
            }
            let ext = shown.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()).unwrap_or_default();
            if !meta.is_file() || meta.len() > MAX_BYTES || !ALLOWED_EXT.contains(&ext.as_str()) || files.len() >= MAX_FILES {
                if skipped.len() < MAX_FILES {
                    skipped.push(shown);
                }
                continue;
            }
            let data = match std::fs::read(e.path()) {
                Ok(d) => d,
                Err(err) => {
                    unreadable(&mut skipped, &mut lost, &shown, &err);
                    continue;
                }
            };
            let mut name = shown.clone();
            let mut n = 1;
            while results.join(&name).exists() {
                n += 1;
                name = format!("{}-{}", n, shown);
            }
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(results.join(&name))?;
            f.write_all(&data)?;
            files.push(ResultFile { name, bytes: data.len() as u64 });
        }
    }
    Ok((files, skipped, lost))
}

/// テキストの結果の先頭（窓と端末に出す）。普通のファイルだけを読む
pub fn text_preview(dir: &Path, name: &str, max_chars: usize) -> Option<String> {
    let ext = name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase())?;
    if !["txt", "md", "json", "csv"].contains(&ext.as_str()) || name.contains('/') {
        return None;
    }
    let p = dir.join(name);
    if !std::fs::symlink_metadata(&p).ok()?.is_file() {
        return None;
    }
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(&p).ok()?.take(max_chars as u64 * 4).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).chars().take(max_chars).collect())
}

#[cfg(test)]
mod tests {
    use super::super::plan::check_command;
    use super::*;

    fn entry(cmd: &str) -> PlanEntry {
        let (status, reasons, notes, ecosystem, argv) = check_command(cmd);
        PlanEntry { index: 0, method: "pip".into(), command: cmd.into(), source: "README.md".into(), status, reasons, notes, ecosystem, argv }
    }

    fn usage(command: &str, input: &str, output: &str) -> UsageExample {
        UsageExample { command: command.into(), source: "README.md".into(), quote: command.into(), input: input.into(), input_kind: "pdf".into(), output: output.into(), needs_api_key: false, needs_gpu: false }
    }

    fn readme(text: &str) -> Vec<FetchedFile> {
        vec![FetchedFile { path: "README.md".into(), bytes: text.len() as u64, content: text.into() }]
    }

    fn ev(u: UsageExample) -> Evaluation {
        let mut e: Evaluation = serde_json::from_str(r#"{"summary":"x","kind":"cli","injection":{"level":"none"}}"#).unwrap();
        e.usage = vec![u];
        e
    }

    #[test]
    fn the_input_and_output_are_replaced_with_the_sample_and_the_work_folder() {
        let files = readme("conv report.pdf -o out/result.md > log.txt");
        let p = sample_plan(&ev(usage("conv report.pdf -o out/result.md", "report.pdf", "out/result.md")), 3, &files, &[entry("pip install 'conv[all]>=1'")]).unwrap();
        assert_eq!(p.argv, ["conv", "/trial/in/sample.pdf", "-o", "/trial/out/result.md"]);
        assert_eq!(p.help, ["conv", "--help"]);
        assert_eq!(p.dist.as_deref(), Some("conv"));
    }

    #[test]
    fn cases_that_cannot_be_tried_say_why() {
        let files = readme("conv a.pdf\nconv a.pdf | less\nsh a.pdf\n");
        let pip = [entry("pip install conv")];
        let why = |u: UsageExample, schema: i64, plan: &[PlanEntry]| sample_plan(&ev(u), schema, &files, plan).unwrap_err();
        assert!(why(usage("conv a.pdf", "a.pdf", ""), 2, &pip).contains("再評価"));
        assert!(why(usage("conv a.pdf", "a.pdf", ""), 3, &[entry("npm install conv")]).contains("対象外"));
        assert!(why(usage("conv b.pdf", "b.pdf", ""), 3, &pip).contains("そのまま見つからない"), "本文に無いコマンドは使わない");
        assert!(why(usage("conv a.pdf | less", "a.pdf", ""), 3, &pip).contains("単純な 1 コマンド"));
        assert!(why(usage("sh a.pdf", "a.pdf", ""), 3, &pip).contains("sh で始まる"));
        assert!(why(usage("conv a.pdf", "other", ""), 3, &pip).contains("入力ファイルの指定"));
        assert!(why(usage("conv a.pdf", "a.pdf", "a.pdf"), 3, &pip).contains("出力先"));
        assert!(why(UsageExample { needs_api_key: true, ..usage("conv a.pdf", "a.pdf", "") }, 3, &pip).contains("API キー"));
        assert!(why(UsageExample { needs_gpu: true, ..usage("conv a.pdf", "a.pdf", "") }, 3, &pip).contains("GPU"));
        assert!(why(UsageExample { input_kind: "audio".into(), ..usage("conv a.pdf", "a.pdf", "") }, 3, &pip).contains("見本が無い"));
    }

    #[test]
    fn only_usage_examples_from_the_root_readme_are_run() {
        let plan_for = |path: &str| {
            let files = [FetchedFile { path: path.into(), bytes: 12, content: "conv a.pdf".into() }];
            let mut u = usage("conv a.pdf", "a.pdf", "");
            u.source = path.into();
            sample_plan(&ev(u), 3, &files, &[entry("pip install conv")])
        };
        for ok in ["README.md", "README.rst", "Readme"] {
            assert!(plan_for(ok).is_ok(), "{ok}");
        }
        for bad in ["docs/usage.md", "examples/README.md", "setup.py"] {
            assert!(plan_for(bad).unwrap_err().contains("README に無い"), "{bad}");
        }
    }

    #[test]
    fn the_install_that_provides_the_command_is_chosen() {
        let files = readme("conv a.pdf\npython -m pkg.cli a.pdf\n");
        let at = |i: usize, cmd: &str| PlanEntry { index: i, ..entry(cmd) };
        let pick = |cmd: &str, plan: &[PlanEntry]| sample_plan(&ev(usage(cmd, "a.pdf", "")), 3, &files, plan).map(|p| p.install_index);
        let prep = [at(0, "pip install torch"), at(1, "pip install -e ."), at(2, "pip install 'conv[pdf]'")];
        assert_eq!(pick("conv a.pdf", &prep), Ok(2), "準備用の pip の行は選ばない");
        assert_eq!(pick("python -m pkg.cli a.pdf", &[at(0, "pip install torch"), at(1, "pip install pkg")]), Ok(1));
        assert_eq!(pick("conv a.pdf", &[at(0, "pip install convkit"), at(1, "pip install 'convkit[all]'")]), Ok(0), "1 通りのパッケージなら、名前が違っても使う");
        assert!(pick("conv a.pdf", &[at(0, "pip install torch"), at(1, "pip install other")]).unwrap_err().contains("どの入れ方"));
    }

    #[test]
    fn local_scripts_and_dangerous_first_words_are_refused_with_a_reason() {
        let commands = ["python convert.py a.pdf", "python3 convert.py a.pdf", "node x.js a.pdf", "./tool a.pdf", "X=1 a.pdf", "-x a.pdf", "curl a.pdf", "rm a.pdf"];
        let files = readme(&commands.join("\n"));
        for c in commands {
            let why = sample_plan(&ev(usage(c, "a.pdf", "")), 3, &files, &[entry("pip install conv")]).unwrap_err();
            assert!(why.contains("使用例が"), "{c}: {why}");
        }
    }

    #[test]
    fn folder_like_outputs_stay_inside_the_work_folder() {
        for (output, want) in [(".", "/trial/out/output"), ("..", "/trial/out/output"), ("out/", "/trial/out/out")] {
            let cmd = format!("conv a.pdf -o {}", output);
            let p = sample_plan(&ev(usage(&cmd, "a.pdf", output)), 3, &readme(&cmd), &[entry("pip install conv")]).unwrap();
            assert_eq!(p.argv[3], want, "{output}");
        }
    }

    fn forced_runnable(argv: &[&str]) -> PlanEntry {
        PlanEntry {
            index: 0, method: "pip".into(), command: argv.join(" "), source: "README.md".into(),
            status: Status::Runnable, reasons: vec![], notes: vec![], ecosystem: Some("python".into()),
            argv: Some(argv.iter().map(|s| s.to_string()).collect()),
        }
    }

    /// 手元の中身が要る入れ方（`-r`・`-e`・`.`）は、コンテナには何も無いので、状態が「実行できる」でも、見本の対象にしない
    #[test]
    fn installs_that_need_local_files_are_never_a_sample_install_even_if_marked_runnable() {
        assert!(is_pip_install(&forced_runnable(&["pip", "install", "tinyslug"])), "対照: ふつうの入れ方は対象");
        for argv in [
            &["pip", "install", "-r", "requirements.txt"][..],
            &["pip", "install", "--requirement", "requirements.txt"],
            &["pip", "install", "-e", "."],
            &["pip", "install", "--editable", "."],
            &["pip", "install", "."],
            &["pip", "install", "./pkg"],
            &["pip", "install", ".[extra]"],
            &["python", "-m", "pip", "install", "-r", "requirements.txt"],
            &["uv", "pip", "install", "-e", "."],
        ] {
            assert!(!is_pip_install(&forced_runnable(argv)), "{argv:?}");
        }
    }

    /// 向きを変える記号・制御文字・先頭の「.」は、見える名前では、無害な形に直す
    #[test]
    fn output_names_with_direction_marks_control_chars_or_a_leading_dot_are_neutralised() {
        assert_eq!(safe_name("a\u{202e}b.txt"), "a_b.txt");
        assert_eq!(safe_name("a\u{2066}b\u{200f}c.txt"), "a_b_c.txt");
        assert_eq!(safe_name("a\nb\u{7}.txt"), "a_b_.txt");
        assert_eq!(safe_name(".x.txt"), "_.x.txt");
        assert_eq!(safe_name("a/b:c.txt"), "a_b_c.txt");
        // 写したあとの名前も、同じ（隠しファイルにならず、拡張子の見た目を偽れない）
        let (root, d) = work_dirs("names");
        std::fs::write(d.work.join("a\u{202e}b.txt"), "1").unwrap();
        std::fs::write(d.work.join(".x.txt"), "2").unwrap();
        let (files, _) = collect_results(&d.work, &d.results).unwrap();
        let mut names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["_.x.txt", "a_b.txt"]);
        assert!(d.results.join("_.x.txt").is_file() && !d.results.join(".x.txt").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 読めないファイルやフォルダが 1 つあっても、写せたものの一覧は残り、読めなかったものの名前と理由が残る
    #[test]
    fn an_unreadable_file_or_folder_is_skipped_with_a_reason_and_the_rest_is_still_copied() {
        use std::os::unix::fs::PermissionsExt;
        let (root, d) = work_dirs("unreadable");
        std::fs::write(d.work.join("good.txt"), "ok").unwrap();
        std::fs::write(d.work.join("secret.txt"), "no").unwrap();
        std::fs::set_permissions(d.work.join("secret.txt"), std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::create_dir_all(d.work.join("locked")).unwrap();
        std::fs::write(d.work.join("locked/inner.txt"), "x").unwrap();
        std::fs::set_permissions(d.work.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = collect_results(&d.work, &d.results);
        // 後片付けのために、権限を戻す
        std::fs::set_permissions(d.work.join("secret.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(d.work.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let (files, skipped) = r.expect("読めないものが 1 つあっても、全体は失敗にしない");
        assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["good.txt"]);
        assert!(skipped.iter().any(|s| s.starts_with("secret.txt") && (s.contains("読めませんでした") || s.contains("could not be read"))), "{skipped:?}");
        assert!(skipped.iter().any(|s| s.starts_with("locked") && (s.contains("読めませんでした") || s.contains("could not be read"))), "{skipped:?}");
        std::fs::remove_dir_all(&root).unwrap();
        // 作業フォルダ自体が読めないときは、失敗にする
        assert!(collect_results(Path::new("/no/such/work/dir"), Path::new("/tmp")).is_err());
    }

    fn work_dirs(tag: &str) -> (PathBuf, SampleDirs) {
        let root = std::env::temp_dir().join(format!("mrtrial_sample_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = SampleDirs::create(&root, 1, InputKind::Text).unwrap();
        (root, d)
    }

    #[test]
    fn output_that_is_too_big_too_many_or_too_deep_is_not_copied() {
        let (root, d) = work_dirs("big");
        std::fs::File::create(d.work.join("huge.txt")).unwrap().set_len(MAX_BYTES + 1).unwrap();
        let deep = d.work.join("1/2/3/4/5/6/7");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("deep.txt"), "x").unwrap();
        let (files, skipped) = collect_results(&d.work, &d.results).unwrap();
        assert!(files.is_empty(), "{files:?}");
        assert_eq!(skipped, ["huge.txt", "1_2_3_4_5_6_7"]);
        std::fs::remove_dir_all(&root).unwrap();

        let (root, d) = work_dirs("many");
        for i in 0..=MAX_FILES {
            std::fs::write(d.work.join(format!("{:03}.txt", i)), "x").unwrap();
        }
        let (files, skipped) = collect_results(&d.work, &d.results).unwrap();
        assert_eq!((files.len(), skipped), (MAX_FILES, vec!["100.txt".to_string()]));
        assert_eq!(std::fs::read_dir(&d.results).unwrap().count(), MAX_FILES);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn outputs_that_flatten_to_the_same_name_are_both_kept() {
        let (root, d) = work_dirs("same");
        std::fs::create_dir_all(d.work.join("a")).unwrap();
        std::fs::write(d.work.join("a/b.txt"), "nested").unwrap();
        std::fs::write(d.work.join("a_b.txt"), "flat").unwrap();
        let (files, _) = collect_results(&d.work, &d.results).unwrap();
        assert_eq!(files.len(), 2);
        assert_ne!(files[0].name, files[1].name);
        let mut bodies: Vec<String> = files.iter().map(|f| std::fs::read_to_string(d.results.join(&f.name)).unwrap()).collect();
        bodies.sort();
        assert_eq!(bodies, ["flat", "nested"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_plain_files_of_known_kinds_are_copied_without_exec_permission() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("mrtrial_sample_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = SampleDirs::create(&root, 1, InputKind::Csv).unwrap();
        assert_eq!(std::fs::read(d.input.join("sample.csv")).unwrap(), InputKind::Csv.bytes());
        std::fs::write(d.work.join("r.txt"), "result").unwrap();
        std::fs::set_permissions(d.work.join("r.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(d.work.join("run.command"), "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d.work.join("link.txt")).unwrap();
        std::os::unix::fs::symlink("/etc", d.work.join("linkdir")).unwrap();
        std::fs::create_dir_all(d.work.join("x.app")).unwrap();
        std::fs::write(d.work.join("x.app/.hidden.md"), "h").unwrap();
        let (files, skipped) = collect_results(&d.work, &d.results).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["r.txt", "x.app_.hidden.md"]);
        assert_eq!(skipped, ["link.txt", "linkdir", "run.command"]);
        assert_eq!(std::fs::metadata(d.results.join("r.txt")).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(text_preview(&d.results, "r.txt", 3).as_deref(), Some("res"));
        assert_eq!(text_preview(&d.results, "../in/sample.csv", 3), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
