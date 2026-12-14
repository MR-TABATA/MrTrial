//! 画面とメッセージの言語。`MRTRIAL_LANG=ja|en`、無ければ端末のロケール（`ja` で始まれば日本語）。
//! 文章は、使う場所に `tr!("日本語", "English")`（書式つきは `tf!`）と並べて書く。

#[cfg(not(test))]
pub fn english() -> bool {
    static EN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *EN.get_or_init(|| {
        let v = ["MRTRIAL_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
        !v.is_some_and(|v| v.starts_with("ja"))
    })
}

/// 試験では、環境によらず日本語。英語の文を確かめるときは `test_english` で切り替える（このスレッドだけ）
#[cfg(test)]
pub fn english() -> bool {
    TEST_ENGLISH.with(|c| c.get())
}

#[cfg(test)]
thread_local!(static TEST_ENGLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

#[cfg(test)]
pub fn test_english(on: bool) {
    TEST_ENGLISH.with(|c| c.set(on));
}

#[macro_export]
macro_rules! tr {
    ($ja:expr, $en:expr $(,)?) => {
        if $crate::lang::english() { $en } else { $ja }
    };
}

#[macro_export]
macro_rules! tf {
    ($ja:literal, $en:literal $(, $($rest:tt)*)?) => {
        if $crate::lang::english() { format!($en $(, $($rest)*)?) } else { format!($ja $(, $($rest)*)?) }
    };
}
