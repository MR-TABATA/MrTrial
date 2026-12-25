import XCTest
@testable import MrTrial

/// 外向きの通信を開ける道具は、コマンドから決める。画面に選ぶ操作は無い
final class EgressButtonTests: XCTestCase {
    private let item = TrialListItem(item_id: 7, session_id: 1, repo: "o/r", url: "u", status: "evaluated", created_at: "",
                                     evaluated: true, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: nil)

    func testNothingIsOpenedWhenTheCommandIsUnknown() {
        let core = FakeCore()
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.runInTerminal(item, index: 0)
        XCTAssertEqual(core.calls, [["launch-script", "7", "--pick", "0"]], "詳細が無ければ、--allow を付けない")
    }

    func testInstallToolsComeFromTheCommand() {
        let all = ["uvx", "pip", "npm", "github"]
        for (command, want) in [("pip install x", ["pip"]), ("uvx server", ["uvx"]), ("npm install -g x", ["npm"]),
                                ("pip install git+https://github.com/o/r", ["pip", "github"]), ("npx github:o/r", ["npm", "github"]),
                                ("docker compose up", ["github"]), ("docker build .", ["github"]), ("docker run o/r", []), ("cargo install x", [])] {
            XCTAssertEqual(TrialRules.planTools(command: command, available: all), want, command)
        }
        XCTAssertEqual(TrialRules.planTools(command: "pip install x", available: []), [], "core の表に無い道具は、開けない")
    }

    func testANameContainingGitHubDoesNotOpenGitHub() {
        let all = ["uvx", "pip", "npm", "github"]
        XCTAssertEqual(TrialRules.planTools(command: "npx -y @modelcontextprotocol/server-github", available: all), ["npm"])
        XCTAssertEqual(TrialRules.planTools(command: "pip install github-mcp", available: all), ["pip"])
        XCTAssertEqual(TrialRules.planTools(command: "pip install x --index-url https://github.company.test/simple", available: all), ["pip"])
        for command in ["pip install git+ssh://git@github.com/o/r", "npm install https://github.com/o/r", "npm i github:o/r"] {
            XCTAssertTrue(TrialRules.planTools(command: command, available: all).contains("github"), command)
        }
    }

    func testOnlyAUvxRunCommandKeepsPyPIOpen() {
        XCTAssertTrue(TrialRules.keepsPyPIInRun(opened: ["uvx"], command: "uvx x"))
        XCTAssertTrue(TrialRules.keepsPyPIInRun(opened: ["uvx"], command: "uv tool run x"))
        XCTAssertFalse(TrialRules.keepsPyPIInRun(opened: ["uvx"], command: "python x.py"))
        XCTAssertFalse(TrialRules.keepsPyPIInRun(opened: ["pip"], command: "uvx x"))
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
