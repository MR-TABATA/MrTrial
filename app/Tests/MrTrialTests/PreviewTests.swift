import XCTest
@testable import MrTrial

final class PreviewTests: XCTestCase {
    private func hit(_ repo: String) -> TrialSearchResult.Hit {
        TrialSearchResult.Hit(repo: repo, url: "https://github.com/\(repo)", stars: 1, language: nil, description: nil, updated_at: "2026-01-01", registered: false)
    }
    private func makeVM(_ core: FakeCore) -> TrialViewModel { TrialViewModel(core: core, dbPath: nil, keys: FakeKeys()) }

    func testPluginLinesBecomeTheRepository() {
        for (input, expected) in [
            ("/plugin marketplace add obra/superpowers-marketplace\n/plugin install superpowers@superpowers-marketplace", ["obra/superpowers-marketplace"]),
            ("$ claude plugin marketplace add https://github.com/o/r#main", ["https://github.com/o/r"]),
            ("claude plugins marketplace add o/r", ["o/r"]),
            ("o/a, o/b\no/c", ["o/a", "o/b", "o/c"]),
            ("markdown editor", ["markdown", "editor"]),
            ("claude code hooks", ["claude", "code", "hooks"]),
        ] {
            XCTAssertEqual(TrialRules.inputTokens(input), expected, input)
        }
        XCTAssertTrue(TrialRules.isPluginInstallOnly("/plugin install x@y"))
        XCTAssertEqual(TrialRules.inputTokens("/plugin install x@y"), [], "検索にも登録にもしない")
        XCTAssertFalse(TrialRules.isPluginInstallOnly("/plugin marketplace add o/r\n/plugin install x@y"))
        XCTAssertFalse(TrialRules.isPluginInstallOnly("install x"))
    }

    func testPreviewIsReadOnceAndNeverRegisters() {
        let core = FakeCore()
        core.autoReply = { _ in (true, #"{"repo":"o/r","text":"hi"}"#) }
        let vm = makeVM(core)
        vm.showPreview(hit("o/r"))
        XCTAssertEqual(vm.preview?.state, .loaded("hi"))
        vm.preview = nil
        vm.showPreview(hit("o/r"))
        XCTAssertEqual(vm.preview?.state, .loaded("hi"))
        XCTAssertEqual(core.calls, [["preview", "--", "o/r"]])
    }

    func testLateReplyDoesNotReplaceTheNewRowAndFailureCanBeRetried() {
        let core = FakeCore()
        let vm = makeVM(core)
        vm.showPreview(hit("o/a"))
        vm.showPreview(hit("o/b"))
        core.pending[0].completion(true, #"{"repo":"o/a","text":"A"}"#)
        XCTAssertEqual(vm.preview?.state, .loading)
        core.pending[1].completion(false, "回数の上限")
        XCTAssertEqual(vm.preview?.state, .failed("回数の上限"))
        vm.showPreview(hit("o/b"))
        XCTAssertEqual(core.calls.count, 3, "失敗は、覚えない")
        core.pending[2].completion(true, #"{"repo":"o/b","text":null}"#)
        XCTAssertEqual(vm.preview?.state, .loaded(nil))
        vm.preview = nil
        vm.showPreview(hit("o/b"))
        XCTAssertEqual(core.calls.count, 3, "README が無いことも覚えて、取り直さない")
        XCTAssertEqual(vm.preview?.state, .loaded(nil))
    }
}
