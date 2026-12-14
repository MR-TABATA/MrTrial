import Foundation

/// 画面の言語。Mac の言語が日本語なら日本語、ほかは英語（`MRTRIAL_LANG=ja|en` で上書き）。
/// 文章は、使う場所に `tr("日本語", "English")` と並べて書く。
enum AppText {
    static var english: Bool = {
        if let forced = ProcessInfo.processInfo.environment["MRTRIAL_LANG"] { return !forced.hasPrefix("ja") }
        if NSClassFromString("XCTestCase") != nil { return false }   // 試験は、Mac の言語によらず日本語
        return !(Locale.preferredLanguages.first ?? "en").hasPrefix("ja")
    }()
    static var code: String { english ? "en" : "ja" }
}

func tr(_ ja: @autoclosure () -> String, _ en: @autoclosure () -> String) -> String {
    AppText.english ? en() : ja()
}
