import XCTest
@testable import MrTrial

final class TranslateTests: XCTestCase {
    private func readme(_ path: String, _ text: String = "An English project description.") -> TrialDetail.Readme {
        TrialDetail.Readme(path: path, japanese: false, text: text)
    }

    func testLocalizedReadmeWinsAndHidesTheButton() {
        let c = TrialRules.readmeChoices([readme("README.md"), readme("README.ja.md")], translations: [], lang: "ja")
        XCTAssertEqual(c.list.map(\.path), ["README.ja.md", "README.md"])
        XCTAssertNil(c.translatable)
    }

    func testButtonShowsOnlyWithoutALocalizedReadmeAndTheSavedTranslationComesFirst() {
        let c = TrialRules.readmeChoices([readme("README.md")], translations: [], lang: "ja")
        XCTAssertEqual(c.translatable?.path, "README.md")
        let t = [TrialDetail.Translation(path: "README.md", lang: "ja", text: "訳")]
        let d = TrialRules.readmeChoices([readme("README.md")], translations: t, lang: "ja")
        XCTAssertEqual(d.list.map(\.text).first, "訳")
        XCTAssertEqual(d.list.count, 2)
        XCTAssertNil(d.translatable)
        XCTAssertNil(TrialRules.readmeChoices([readme("README.md")], translations: [], lang: "en").translatable)
        XCTAssertNil(TrialRules.readmeChoices([readme("README.md", "これは日本語で書かれた説明です。")], translations: [], lang: "ja").translatable)
    }

    func testReadBasisSaysWhenOnlyDocumentsWereRead() {
        XCTAssertTrue(TrialRules.readBasis(["README.md", "README.ko.md", "LICENSE"]).narrow)
        XCTAssertTrue(TrialRules.readBasis([]).narrow)
        let b = TrialRules.readBasis(["README.md", "package.json", "a/pyproject.toml", "install.sh", "Dockerfile", "go.mod"])
        XCTAssertFalse(b.narrow)
        XCTAssertTrue(b.text.contains("package.json") && b.text.contains("ほか 1 件"))
    }

    func testNoButtonForOtherNamesOfTheSameLanguage() {
        for name in ["README_ja.md", "README-jp.md", "readme.ja-JP.md"] {
            XCTAssertNil(TrialRules.readmeChoices([readme("README.md"), readme(name)], translations: [], lang: "ja").translatable, name)
        }
        XCTAssertNil(TrialRules.readmeChoices([readme("README.md"), readme("README.zh-CN.md")], translations: [], lang: "zh-Hans-CN").translatable)
        XCTAssertNotNil(TrialRules.readmeChoices([readme("README.md")], translations: [], lang: "zh-Hans-CN").translatable)
        XCTAssertNil(TrialRules.readmeChoices([readme("README.md", "这是一个用中文写的说明。")], translations: [], lang: "zh-Hans-CN").translatable)
        XCTAssertEqual(TrialRules.translationLang("ja-JP"), "ja")
        XCTAssertEqual(TrialRules.translationLang("zh-Hant-TW"), "zh-Hant-TW")
    }

    func testReadBasisForDocumentsOnlyAndWithOneConfigFile() {
        XCTAssertTrue(TrialRules.readBasis(["README.md", "LICENSE"]).narrow)
        XCTAssertFalse(TrialRules.readBasis(["README.md", "LICENSE", "package.json"]).narrow)
    }

    func testAFailureThatIsNotACancelShowsTheBanner() {
        let core = FakeCore()
        core.autoReply = { args in args.contains("translate") ? (false, "上限に達しました") : (true, "{}") }
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.readmeLang = "ja"
        vm.translate(TrialListItem(item_id: 3, session_id: 1, repo: "o/r", url: "u", status: "fetched", created_at: "",
                                   evaluated: false, kind: nil, summary: nil, injection_level: nil, problem: nil))
        XCTAssertNil(vm.translatingItem)
        XCTAssertNotNil(vm.banner)
    }

    func testTranslateRunsOnceAndACancelShowsNoError() {
        final class Held: CoreRunning {
            var calls: [[String]] = []
            var finish: ((Bool, String) -> Void)?
            var cancelled = 0
            func run(args: [String], completion: @escaping (Bool, String) -> Void) { calls.append(args) }
            func runCancellable(args: [String], completion: @escaping (Bool, String) -> Void) -> () -> Void {
                calls.append(args); finish = completion
                return { self.cancelled += 1 }
            }
        }
        let core = Held()
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.readmeLang = "ja"
        let item = TrialListItem(item_id: 3, session_id: 1, repo: "o/r", url: "https://github.com/o/r", status: "fetched",
                                 created_at: "", evaluated: false, kind: nil, summary: nil, injection_level: nil, problem: nil)
        vm.translate(item)
        vm.translate(item)
        XCTAssertEqual(core.calls.count, 1)
        XCTAssertEqual(core.calls[0], ["translate", "3", "--lang", "ja", "--yes"])
        vm.cancelTranslation()
        core.finish?(false, "中断しました")
        XCTAssertEqual(core.cancelled, 1)
        XCTAssertNil(vm.translatingItem)
        XCTAssertNil(vm.banner)
    }
}
