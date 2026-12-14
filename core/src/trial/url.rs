//! 試用シナリオ: GitHub の URL の解析と検査。
//! 取得先の組み立てに使うので、owner / repo は厳しく検査する（パス・クエリへの混入を防ぐ）。

use anyhow::{anyhow, bail, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub owner: String,
    pub repo: String,
}

impl RepoRef {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub fn canonical_url(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.repo)
    }
}

fn valid_owner(s: &str) -> bool {
    !s.is_empty() && s.len() <= 39 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn valid_repo(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

/// `https://github.com/<owner>/<repo>`（`.git`・末尾の `/`・`/tree/...`・クエリ・フラグメント付きも可）を解析する。
/// `<owner>/<repo>` の形（スキームなし・スラッシュ 1 つだけ）も受け付ける。owner・repo は、同じ厳しさで検査する。
pub fn parse_github_url(input: &str) -> Result<RepoRef> {
    let s = input.trim();
    let short = s.trim_end_matches('/');
    if !short.contains("://") && short.matches('/').count() == 1 && !short.starts_with('/') && !short.ends_with('/') {
        return parse_github_url(&format!("https://github.com/{}", short));
    }
    let rest = s
        .strip_prefix("https://")
        .ok_or_else(|| anyhow!("{}", crate::tf!("owner/repo か、https://github.com/… の形で指定してください: {}", "Give owner/repo or https://github.com/…: {}", s)))?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let mut parts = rest.split('/');
    let host = parts.next().unwrap_or("");
    if host != "github.com" && host != "www.github.com" {
        bail!("{}", crate::tf!("GitHub（github.com）の URL だけに対応しています: {}", "Only GitHub (github.com) URLs are supported: {}", s));
    }
    let owner = parts.next().unwrap_or("");
    let repo_raw = parts.next().unwrap_or("");
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    if !valid_owner(owner) {
        bail!("{}", crate::tf!("owner の形が不正です: '{}'（{}）", "Invalid owner: '{}' ({})", owner, s));
    }
    if !valid_repo(repo) {
        bail!("{}", crate::tf!("リポジトリ名の形が不正です: '{}'（{}）", "Invalid repository name: '{}' ({})", repo, s));
    }
    Ok(RepoRef {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_decorated_urls() {
        for u in [
            "https://github.com/microsoft/markitdown",
            "https://github.com/microsoft/markitdown/",
            "https://github.com/microsoft/markitdown.git",
            "https://github.com/microsoft/markitdown/tree/main/packages",
            "https://github.com/microsoft/markitdown?tab=readme#x",
            "https://www.github.com/microsoft/markitdown",
            "  https://github.com/microsoft/markitdown  ",
        ] {
            let r = parse_github_url(u).unwrap_or_else(|e| panic!("{u}: {e}"));
            assert_eq!(r.full_name(), "microsoft/markitdown", "{u}");
        }
    }

    #[test]
    fn accepts_owner_slash_repo_shorthand_with_the_same_strictness() {
        for (u, want) in [
            ("microsoft/markitdown", "microsoft/markitdown"),
            ("  obra/superpowers  ", "obra/superpowers"),
            ("o/r.git", "o/r"),
            ("o/r/", "o/r"),
        ] {
            assert_eq!(parse_github_url(u).unwrap().full_name(), want, "{u}");
        }
        assert_eq!(parse_github_url("o/r").unwrap().canonical_url(), "https://github.com/o/r");
        for bad in ["onlyowner", "/r", "o/", "a/b/c", "a b/c", "a_b/c", "o/..", "github.com/o", "git@github.com:a/b.git", "../x"] {
            assert!(parse_github_url(bad).is_err(), "{bad}");
        }
        // 境界: スキームなしの `github.com/o/r`（スラッシュ 2 つ）は、短縮形ではない → 拒否（https:// が要る）
        assert!(parse_github_url("github.com/o/r").is_err());
        // スキームの形が崩れたもの・ほかのスキームは、拒否
        for bad in ["ftp:/x", "ftp://github.com/o/r", "http://github.com/o/r", "file:///etc/passwd", "o/r/extra", "//github.com/o/r"] {
            assert!(parse_github_url(bad).is_err(), "{bad}");
        }
        // 受け入れる側（URL の形と同じ扱い）: クエリ・フラグメントは、落とす
        assert_eq!(parse_github_url("o/r?x=1").unwrap().full_name(), "o/r");
        assert_eq!(parse_github_url("o/r#frag").unwrap().full_name(), "o/r");
    }

    #[test]
    fn rejects_non_github_and_non_https() {
        assert!(parse_github_url("http://github.com/a/b").is_err());
        assert!(parse_github_url("https://gitlab.com/a/b").is_err());
        assert!(parse_github_url("https://github.com.evil.example/a/b").is_err());
        assert!(parse_github_url("https://github.com@evil.example/a/b").is_err());
        assert!(parse_github_url("git@github.com:a/b.git").is_err());
        assert!(parse_github_url("").is_err());
    }

    #[test]
    fn rejects_bad_owner_or_repo() {
        assert!(parse_github_url("https://github.com/").is_err());
        assert!(parse_github_url("https://github.com/onlyowner").is_err());
        assert!(parse_github_url("https://github.com/a/..").is_err());
        assert!(parse_github_url("https://github.com/a/b c").is_err());
        assert!(parse_github_url("https://github.com/a%2Fb/c").is_err());
        assert!(parse_github_url("https://github.com/a_b/c").is_err());
        assert!(parse_github_url(&format!("https://github.com/{}/c", "x".repeat(40))).is_err());
    }
}
