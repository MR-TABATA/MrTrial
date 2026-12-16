import XCTest
@testable import MrTrial

/// 外向きの通信を開ける道具のボタン: 初期は全部オフ・覚えない・押したものだけを決まった順で `--allow` に渡す
final class EgressButtonTests: XCTestCase {
    private let item = TrialListItem(item_id: 7, session_id: 1, repo: "o/r", url: "u", status: "evaluated", created_at: "",
                                     evaluated: true, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: nil)
    private func makeVM(_ core: FakeCore) -> TrialViewModel { TrialViewModel(core: core, dbPath: nil, keys: FakeKeys()) }

    func testNothingIsPressedByDefault() {
        let core = FakeCore()
        let vm = makeVM(core)
        vm.runInTerminal(item, index: 0)
        XCTAssertEqual(core.calls, [["launch-script", "7", "--pick", "0"]], "押していなければ、--allow を付けない")
        XCTAssertEqual(vm.allowList(TrialViewModel.planKey(item)), [])
    }

    func testPressedToolsGoInTheFixedOrderNotThePressedOrder() {
        let core = FakeCore()
        let vm = makeVM(core)
        let key = TrialViewModel.planKey(item)
        for t in ["github", "pip", "uvx"] { vm.toggleAllow(key, t) }
        vm.runInTerminal(item, index: 1)
        XCTAssertEqual(core.calls, [["launch-script", "7", "--pick", "1", "--allow", "uvx,pip,github"]])
        vm.toggleAllow(key, "pip"); vm.toggleAllow(key, "pip")
        XCTAssertEqual(vm.allowList(key), ["uvx", "pip", "github"], "押し直すと、元に戻る（トグル）")
    }

    func testUnknownToolNamesAreNeverPassedToTheCore() {
        let vm = makeVM(FakeCore())
        let key = TrialViewModel.planKey(item)
        vm.toggleAllow(key, "curl|sh"); vm.toggleAllow(key, "evil.test")
        XCTAssertEqual(vm.allowList(key), [])
    }

    func testPressedStateIsForgottenAfterTheTerminalOpensAndWhenAnotherItemIsSelected() {
        let core = FakeCore()
        core.autoReply = { args in args.first == "launch-script" ? (true, "/x/mrtrial-run-1.command\n") : nil }
        var opened: [URL] = []
        let vm = TrialViewModel(core: core, dbPath: nil, opener: { opened.append($0); return true }, isExecutable: { _ in true }, keys: FakeKeys())
        let key = TrialViewModel.sampleKey(item)
        vm.toggleAllow(key, "pip")
        vm.runSampleInTerminal(item, index: 0)
        XCTAssertEqual(core.calls.last, ["launch-script", "7", "--pick", "0", "--allow", "pip", "--sample"])
        XCTAssertEqual(opened.count, 1)
        XCTAssertEqual(vm.allowList(key), [], "端末を開いたら、押した状態は消える（覚えない）")

        vm.toggleAllow(key, "npm")
        vm.select(8)
        XCTAssertEqual(vm.allowList(key), [], "品目を選び直したら、消える")
    }

    func testPressedStateStaysWhenTheTerminalCouldNotBeOpened() {
        let core = FakeCore()
        core.autoReply = { _ in (false, "boom") }
        let vm = makeVM(core)
        let key = TrialViewModel.planKey(item)
        vm.toggleAllow(key, "npm")
        vm.runInTerminal(item, index: 0)
        XCTAssertNotNil(vm.banner)
        XCTAssertEqual(vm.allowList(key), ["npm"], "開けなかったときは、押した状態を残す（押し直さなくてよい）")
    }

    func testCopiedCommandCarriesTheSameAllowAsTheButton() {
        let vm = makeVM(FakeCore())
        vm.toggleAllow(TrialViewModel.planKey(item), "pip")
        vm.toggleAllow(TrialViewModel.planKey(item), "npm")
        XCTAssertTrue(vm.approvalCommand(item: item, index: 2).hasSuffix("run 7 --pick 2 --allow pip,npm"))
        let other = TrialListItem(item_id: 8, session_id: 1, repo: "o/x", url: "u", status: "evaluated", created_at: "",
                                  evaluated: true, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: nil)
        XCTAssertTrue(vm.approvalCommand(item: other, index: 2).hasSuffix("run 8 --pick 2"), "別の品目には、移らない")
    }

    func testInstallAndSampleHaveSeparatePressedState() {
        let vm = makeVM(FakeCore())
        vm.toggleAllow(TrialViewModel.planKey(item), "pip")
        XCTAssertEqual(vm.allowList(TrialViewModel.sampleKey(item)), [], "入れ方で押したものは、見本の実行には効かない")
        vm.toggleAllow(TrialViewModel.sampleKey(item), "npm")
        XCTAssertEqual(vm.allowList(TrialViewModel.planKey(item)), ["pip"])
    }

    func testHintNamesTheToolTheInstallUsesButNeverPressesIt() {
        XCTAssertEqual(TrialRules.hintTool(forCommand: "pip install markitdown"), "pip")
        XCTAssertEqual(TrialRules.hintTool(forCommand: "python3 -m pip install x"), "pip")
        XCTAssertEqual(TrialRules.hintTool(forCommand: "uv pip install x"), "pip")
        XCTAssertEqual(TrialRules.hintTool(forCommand: "uvx markitdown x.pdf"), "uvx")
        XCTAssertEqual(TrialRules.hintTool(forCommand: "npx foo"), "npm")
        XCTAssertNil(TrialRules.hintTool(forCommand: "git clone https://github.com/o/r"), "知らない形は、ヒントを出さない")
        XCTAssertNil(TrialRules.hintTool(forCommand: ""))
    }

    func testTheCoreJSONForTheToolTableAndTheTrafficRecordIsRead() throws {
        let json = #"""
        {"egress":{"tools":["pip"],"dropped":1,"entries":[
           {"verdict":"allow","host":"pypi.org","port":443,"count":2,"reason":null},
           {"verdict":"deny","host":"registry.npmjs.org","port":443,"count":3,"reason":"許可リストにない"}],
         "suggest":["npm"],"uncovered":["evil.test"]},
         "id":1,"status":"ok","mode":"direct","image":"i","container":"c","started_at":null,"finished_at":null,
         "cleanup":"deleted","error":null,"published_port":null,"ready_ms":null,"stop_reason":null,"server_log_tail":null,"commands":[],"sample":null}
        """#
        let r = try JSONDecoder().decode(TrialDetail.Run.self, from: Data(json.utf8))
        let e = try XCTUnwrap(r.egress)
        XCTAssertEqual(e.tools, ["pip"]); XCTAssertEqual(e.dropped, 1)
        XCTAssertEqual(e.entries.map(\.verdict), ["allow", "deny"]); XCTAssertEqual(e.entries[1].count, 3)
        XCTAssertEqual(e.suggest, ["npm"]); XCTAssertEqual(e.uncovered, ["evil.test"])
        let plain = try JSONDecoder().decode(TrialDetail.Run.self, from: Data(json.replacingOccurrences(of: #""egress":{"#, with: #""x":{"#).utf8))
        XCTAssertNil(plain.egress, "ボタンを押さなかった実行（欄が無い・null）は nil")
        let tools = try JSONDecoder().decode([TrialDetail.EgressTool].self, from: Data(#"[{"name":"pip","hosts":["pypi.org","files.pythonhosted.org"]}]"#.utf8))
        XCTAssertEqual(tools.first?.hosts.count, 2)
    }
}

final class EgressHintTextTests: XCTestCase {
    func testSampleHintSaysNewContainerAndAsksForTheInstallToolOnlyWhenItIsNotSelectedYet() {
        let h = TrialRules.sampleEgressHint(installCommand: "pip install conv", chosen: [])
        XCTAssertTrue(h.hasPrefix("新しいコンテナで「pip install conv」を実行します。下のボタンで pip を指定してください。\n"), h)
        XCTAssertTrue(h.contains("見本を処理するコマンドを動かす間は閉じます"), h)
        for bad in ["入れ直", "やり直", "が要ります", "上で", "残りません"] { XCTAssertFalse(h.contains(bad), "\(bad): \(h)") }
        let done = TrialRules.sampleEgressHint(installCommand: "pip install conv", chosen: ["pip"])
        XCTAssertTrue(done.hasPrefix("新しいコンテナで「pip install conv」を実行します。\n"), "指定済みでも、新しいコンテナは言う: \(done)")
        XCTAssertFalse(done.contains("指定してください"))
        XCTAssertFalse(TrialRules.sampleEgressHint(installCommand: "cargo install x", chosen: []).contains("指定してください"), "分からない道具は、求めない")
        XCTAssertTrue(TrialRules.sampleEgressHint(installCommand: nil, chosen: []).hasPrefix("新しいコンテナで始めます。"))
        XCTAssertEqual(TrialRules.planEgressHint(command: "pip install conv"), "pip を指定してください（この入れ方が pip を使います）")
        XCTAssertNil(TrialRules.planEgressHint(command: "cargo install x"))
    }
}
