//! 試用シナリオ（GitHub の URL を読んで評価し、記録する）。
//! LLM を呼ぶのは `runner`（`mrtrial eval` の確認のあと）だけ。ほかは LLM を呼ばない。

pub mod cli;
pub mod db;
pub mod egress;
pub mod eval;
pub mod apple_container;
pub mod github;
pub mod isolation;
pub mod plan;
pub mod run;
pub mod runner;
pub mod sample;
pub mod translate;
pub mod url;

/// injection の試験（開発用・テストのときだけ）。LLM を呼ぶ実走は、`#[ignore]` と環境変数の二重の鍵つき。
#[cfg(test)]
mod injection;
