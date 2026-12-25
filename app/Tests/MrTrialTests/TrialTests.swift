import XCTest
@testable import MrTrial

// core が実際に出した JSON（架空のデモ品目 fixture/node-demo と、add --json の結果）。
// core の出力の形が変わったら、ここで落ちる＝窓に「形式が想定と違います」が出る前に気づける。
let itemsSample = #"{"items":[{"created_at":"2026-12-12T05:56:52.988530+00:00","evaluated":true,"injection_level":"none","item_id":1,"kind":"ライブラリ","problem":null,"repo":"fixture/node-demo","session_id":1,"status":"evaluated","summary":"架空のデモ。node（npm・npx）と python（pip）の入れ方が並んでいる","url":"https://github.com/fixture/node-demo","version":1}],"latest_session_id":1}"#
private let showSample = #"{"evaluation":{"cost_usd":null,"created_at":"2026-12-12T05:56:53Z","duration_ms":null,"injection":{"findings":[],"level":"none"},"kind":"ライブラリ","model":"hand-made-fixture","plan":[{"command":"npm install is-odd","ecosystem":"node","index":0,"label":"実行できる","method":"npm","notes":["バージョンの指定なし（その時の最新版が入る）"],"reasons":[],"sandbox_image":"node:lts-slim","source":"README.md","status":"runnable"},{"command":"npx semver 1.2.3","ecosystem":"node","index":1,"label":"注意つきで実行できる","method":"npx","notes":["バージョンの指定なし（その時の最新版が入る）"],"reasons":["npx は、取得したものを、そのまま実行する"],"sandbox_image":"node:lts-slim","source":"README.md","status":"caution"},{"command":"npm install -g is-odd","ecosystem":"node","index":2,"label":"実行できる","method":"npm","notes":["バージョンの指定なし（その時の最新版が入る）"],"reasons":[],"sandbox_image":"node:lts-slim","source":"README.md","status":"runnable"},{"command":"pip install six","ecosystem":"python","index":3,"label":"実行できる","method":"pip","notes":["バージョンの指定なし（その時の最新版が入る）"],"reasons":[],"sandbox_image":"python:3.12-slim","source":"README.md","status":"runnable"}],"requires":{"env_vars":[],"notes":[],"runtimes":[],"services":[]},"risks":[],"summary":"架空のデモ。node（npm・npx）と python（pip）の入れ方が並んでいる","unknowns":[],"version":1},"fetch":{"bytes":130,"default_branch":"main","description":"架空のデモ（node と python の入れ方）","fetched_at":"2026-12-12T05:56:53Z","files":[{"bytes":130,"path":"README.md"}],"license":"MIT","ref_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","skipped":[],"tree_truncated":false,"truncated":false},"history":[{"cost_usd":null,"created_at":"2026-12-12T05:56:53Z","error":null,"injection_level":"none","ok":true,"version":1}],"item":{"created_at":"2026-12-12T05:56:52.988530+00:00","item_id":1,"repo":"fixture/node-demo","session_id":1,"status":"evaluated","url":"https://github.com/fixture/node-demo"},"last_error":null,"problem":null,"refetched_after_evaluation":false}"#
// core の `show` の runs（実際の出力の形。実行 7=サーバー型の成功（架空のデモ DB）、実行 8=失敗＋片付け失敗の例）。静的な写し
private let runsSample = #"[{"cleanup":"leftover","commands":[{"display":"pip install 'x y'","duration_ms":1200,"exit_code":1,"seq":0,"stderr_tail":"ERROR: no matching distribution","stdout_tail":"","timed_out":false}],"container":"mrtrial-8","error":"1 番目のコマンドが、終了コード 1 で終わりました","finished_at":"2026-12-12T07:20:27.143030+00:00","id":8,"image":"python:3.12-slim","mode":"direct","published_port":null,"ready_ms":null,"server_log_tail":null,"started_at":"2026-12-12T07:20:20.100000+00:00","status":"failed","stop_reason":null},{"cleanup":"deleted","commands":[],"container":"mrtrial-7","error":null,"finished_at":"2026-12-12T07:16:27.143030+00:00","id":7,"image":"ghcr.io/astral-sh/uv:python3.12-bookworm-slim","mode":"serve","published_port":8000,"ready_ms":9803,"server_log_tail":"Scheduler skipped: django_apscheduler tables not found","started_at":"2026-12-12T07:14:58.142470+00:00","status":"ok","stop_reason":"user"}]"#
private func detailWithRuns(_ runs: String = runsSample) -> String { String(showSample.dropLast()) + #","runs":"# + runs + "}" }
private func runJSON(status: String = "running", mode: String = "serve", finished: Bool = false, ready: Bool = true, port: Int? = 8000) -> TrialDetail.Run {
    let json = #"{"cleanup":"pending","commands":[],"container":"mrtrial-9","error":null,"finished_at":\#(finished ? "\"2026-12-12T07:30:00+00:00\"" : "null"),"id":9,"image":"i","mode":"\#(mode)","published_port":\#(port.map(String.init) ?? "null"),"ready_ms":\#(ready ? "1200" : "null"),"server_log_tail":null,"started_at":"2026-12-12T07:29:00+00:00","status":"\#(status)","stop_reason":null}"#
    return try! JSONDecoder().decode(TrialDetail.Run.self, from: Data(json.utf8))
}
private let addSample = #"{"added":[{"item_id":1,"kind":"new","repo":"o/ok","session_id":1}],"rejected":[{"input":"bad url","reason":"owner/repo か、https://github.com/… の形で指定してください: bad url"}],"session_id":1}"#

/// core の偽物。`autoReply` が答えを返す引数はその場で返し、返さないものは、保留して、あとで手で完了させる
final class FakeCore: CoreRunning {
    var calls: [[String]] = []
    var pending: [(args: [String], completion: (Bool, String) -> Void)] = []
    var autoReply: (([String]) -> (Bool, String)?)?

    func run(args: [String], completion: @escaping (Bool, String) -> Void) {
        calls.append(args)
        if let r = autoReply?(args) { completion(r.0, r.1) } else { pending.append((args, completion)) }
    }
    func count(containing s: String) -> Int { calls.filter { $0.contains(s) }.count }
}

final class TrialRulesTests: XCTestCase {
    func testRunButtonShowsOnlyWhenRunnableInSandbox() {
        XCTAssertTrue(TrialRules.showRunButton(runnableInSandbox: true))
        XCTAssertFalse(TrialRules.showRunButton(runnableInSandbox: false))
    }

    func testServeButtonIsHiddenForInstallOnlyCommands() {
        for c in ["pip install x", "uv pip install -U \"mineru>=4.0,<5\"", "npm install -g x", "npm install", "cargo install x", "docker build ."] {
            XCTAssertFalse(TrialRules.showServeButton(runnableInSandbox: true, command: c), c)
        }
        for c in ["uvx x serve", "npx x", "docker run -p 80:80 x", "docker compose up", "npm start", "pip-tool serve"] {
            XCTAssertTrue(TrialRules.showServeButton(runnableInSandbox: true, command: c), c)
        }
        XCTAssertFalse(TrialRules.showServeButton(runnableInSandbox: false, command: "npx x"))
    }

    func testOnlyResultFoldersMadeByTheCoreAreOpened() {
        XCTAssertEqual(TrialRules.resultsFolder("/Users/x/.mrtrial/sample-runs/3/results")?.path, "/Users/x/.mrtrial/sample-runs/3/results")
        for bad in ["/Applications/Calculator.app", "/x/sample-runs/3/work", "/x/sample-runs/abc/results", "/x/sample-runs/3/results/..", "sample-runs/3/results", "/x/sample-runs/../results"] {
            XCTAssertNil(TrialRules.resultsFolder(bad), bad)
        }
    }

    func testSampleRunThatInstalledCountsAsInstalledEvenWhenTheUsageFailed() throws {
        let marks = try JSONDecoder().decode([TrialListItem.RunMark].self, from: Data(#"[{"id":1,"status":"failed","mode":"sample","ready_ms":null}]"#.utf8))
        XCTAssertEqual(TrialOverview.installs(marks), .yes(runId: 1))
        XCTAssertEqual(TrialOverview.works(marks), .untried, "見本の実行は、動くの合否にしない")
    }

    func testOverviewShowsOnlyTheNewestSampleRunEvenWhenItFailed() {
        func run(_ id: Int, mode: String, status: String, files: Int?) -> TrialDetail.Run {
            let sample = files.map { TrialDetail.Run.Sample(input_kind: "pdf", dir: "/d", files: Array(repeating: .init(name: "a.md", bytes: 1, preview: nil), count: $0), skipped: []) }
            return TrialDetail.Run(sample: sample, id: id, status: status, mode: mode, image: "i", container: "c", started_at: nil, finished_at: nil,
                                   cleanup: "deleted", error: nil, published_port: nil, ready_ms: nil, stop_reason: nil, server_log_tail: nil, commands: [])
        }
        let ok = run(1, mode: "sample", status: "ok", files: 1)
        XCTAssertEqual(TrialRules.latestSampleRun([run(2, mode: "sample", status: "failed", files: 0), ok])?.id, 2, "前の成功を、今回の結果に見せない")
        XCTAssertEqual(TrialRules.latestSampleRun([run(3, mode: "direct", status: "failed", files: 0), ok])?.id, 3, "インストールで失敗した見本の実行")
        XCTAssertEqual(TrialRules.latestSampleRun([run(4, mode: "direct", status: "ok", files: nil), ok])?.id, 1, "見本でない実行は飛ばす")
    }

    func testOnlyResultFilesOfKnownKindsAreOpened() {
        let dir = "/x/sample-runs/3/results"
        XCTAssertEqual(TrialRules.resultFile(dir, name: "document.md")?.path, dir + "/document.md")
        for bad in ["run.command", "a.app", "../a.md", ".a.md", "noext"] {
            XCTAssertNil(TrialRules.resultFile(dir, name: bad), bad)
        }
        XCTAssertNil(TrialRules.resultFile("/x/elsewhere", name: "a.md"))
    }

    func testLaunchScriptPathAcceptsOnlyTheExpectedShape() {
        let good = "/Users/x/.mrtrial/launch/mrtrial-run-1-123.command"
        let yes: (String) -> Bool = { _ in true }
        // 正しい形だけ通る。出力の最後の行を見る（前の行にメッセージがあってもよい）
        XCTAssertEqual(TrialRules.launchScriptPath(ok: true, output: good, isExecutable: yes), good)
        XCTAssertEqual(TrialRules.launchScriptPath(ok: true, output: "note\n" + good, isExecutable: yes), good)
        // 開かないもの
        XCTAssertNil(TrialRules.launchScriptPath(ok: false, output: good, isExecutable: yes), "失敗終了")
        XCTAssertNil(TrialRules.launchScriptPath(ok: true, output: "launch/mrtrial-run-1-1.command", isExecutable: yes), "相対パス")
        XCTAssertNil(TrialRules.launchScriptPath(ok: true, output: "/tmp/mrtrial-run-1-1.sh", isExecutable: yes), "別の拡張子")
        XCTAssertNil(TrialRules.launchScriptPath(ok: true, output: "/tmp/evil.command", isExecutable: yes), "決まった名前を含まない")
        XCTAssertNil(TrialRules.launchScriptPath(ok: true, output: good, isExecutable: { _ in false }), "実行権限なし")
        XCTAssertNil(TrialRules.launchScriptPath(ok: true, output: good + "\nextra line", isExecutable: yes), "最後の行が違う")
        XCTAssertNil(TrialRules.launchScriptPath(ok: true, output: "", isExecutable: yes), "空")
    }
}

final class TrialModelsTests: XCTestCase {
    private func plan(status: String, image: String?) throws -> TrialDetail.Evaluation.Plan {
        let img = image.map { "\"\($0)\"" } ?? "null"
        let json = #"{"index":0,"method":"pip","command":"pip install x","source":"README.md","status":"\#(status)","label":"l","reasons":[],"notes":[],"ecosystem":"python","sandbox_image":\#(img)}"#
        return try JSONDecoder().decode(TrialDetail.Evaluation.Plan.self, from: Data(json.utf8))
    }

    func testRunnableInSandboxNeedsBothTheCheckAndTheImage() throws {
        XCTAssertTrue(try plan(status: "runnable", image: "python:3.12-slim").runnableInSandbox)
        XCTAssertTrue(try plan(status: "caution", image: "node:lts-slim").runnableInSandbox)
        XCTAssertFalse(try plan(status: "runnable", image: nil).runnableInSandbox, "イメージが無い")
        XCTAssertFalse(try plan(status: "denied", image: "python:3.12-slim").runnableInSandbox, "拒否")
        XCTAssertFalse(try plan(status: "unsupported", image: "python:3.12-slim").runnableInSandbox, "未対応")
    }

    func testDecodesWhatCoreActuallyEmits() throws {
        let list = try JSONDecoder().decode(TrialList.self, from: Data(itemsSample.utf8))
        XCTAssertEqual(list.items.count, 1)
        XCTAssertEqual(list.items[0].repo, "fixture/node-demo")
        XCTAssertEqual(list.items[0].status, "evaluated")
        XCTAssertNil(list.items[0].problem)
        XCTAssertEqual(list.latest_session_id, 1)

        let d = try JSONDecoder().decode(TrialDetail.self, from: Data(showSample.utf8))
        XCTAssertEqual(d.item.item_id, 1)
        XCTAssertNil(d.problem)
        XCTAssertNil(d.last_error)
        let ev = try XCTUnwrap(d.evaluation)
        XCTAssertEqual(ev.version, 1)
        XCTAssertEqual(ev.injection.level, "none")
        XCTAssertEqual(ev.plan.map { $0.command }, ["npm install is-odd", "npx semver 1.2.3", "npm install -g is-odd", "pip install six"])
        XCTAssertEqual(ev.plan.map { $0.runnableInSandbox }, [true, true, true, true])
        XCTAssertEqual(ev.plan.map { $0.sandbox_image }, ["node:lts-slim", "node:lts-slim", "node:lts-slim", "python:3.12-slim"])

        let add = try JSONDecoder().decode(TrialAddResult.self, from: Data(addSample.utf8))
        XCTAssertEqual(add.added.map { $0.repo }, ["o/ok"])
        XCTAssertEqual(add.added[0].kind, "new")
        XCTAssertEqual(add.rejected.map { $0.input }, ["bad url"])
        XCTAssertFalse(add.rejected[0].reason.isEmpty)
    }
}

extension TrialRulesTests {
    func testDecodesTheRunsCoreEmitsAndToleratesTheirAbsence() throws {
        let d = try JSONDecoder().decode(TrialDetail.self, from: Data(detailWithRuns().utf8))
        XCTAssertEqual(d.runList.map { $0.id }, [8, 7], "新しい順のまま")
        let failed = d.runList[0], served = d.runList[1]
        XCTAssertEqual(failed.commands.first?.display, "pip install 'x y'")
        XCTAssertEqual(failed.commands.first?.exit_code, 1)
        XCTAssertEqual(failed.cleanup, "leftover")
        XCTAssertEqual(served.mode, "serve")
        XCTAssertEqual(served.published_port, 8000)
        XCTAssertEqual(served.ready_ms, 9803)
        XCTAssertEqual(TrialRules.serveSummary(served), "公開: 127.0.0.1:8000・応答まで 9.8 秒・止めた理由: 本人が止めた")
        // runs の無い古い core の出力も、読める
        let old = try JSONDecoder().decode(TrialDetail.self, from: Data(showSample.utf8))
        XCTAssertTrue(old.runList.isEmpty)
    }

    func testParseServeAcceptsOnlyAPortAndPlainArgs() {
        XCTAssertEqual(TrialRules.parseServe(portText: " 8000 ", argsText: "  web --host 0.0.0.0 --no-browser "), .ok(ServeSpec(port: 8000, args: "web --host 0.0.0.0 --no-browser")))
        XCTAssertEqual(TrialRules.parseServe(portText: "1", argsText: ""), .ok(ServeSpec(port: 1, args: "")))
        XCTAssertEqual(TrialRules.parseServe(portText: "65535", argsText: "--x"), .ok(ServeSpec(port: 65535, args: "--x")))
        for bad in ["", " ", "0", "65536", "80a", "-1", "８０００", "8000\n", "99999999999999999999"] {
            if case .ok = TrialRules.parseServe(portText: bad, argsText: "") { XCTFail("ポート \(bad.debugDescription) は、受け付けない") }
        }
        for bad in ["a\nb", "a\u{1b}[2Jb", "a\rb"] {
            if case .ok = TrialRules.parseServe(portText: "8000", argsText: bad) { XCTFail("引数 \(bad.debugDescription) は、受け付けない") }
        }
    }

    func testBrowserButtonOnlyForALiveReadyServeRun() {
        XCTAssertTrue(TrialRules.showOpenBrowser(runJSON()))
        XCTAssertFalse(TrialRules.showOpenBrowser(runJSON(ready: false)), "まだ応答していない")
        XCTAssertFalse(TrialRules.showOpenBrowser(runJSON(status: "ok", finished: true)), "終わったあとは、出さない")
        XCTAssertFalse(TrialRules.showOpenBrowser(runJSON(mode: "direct")), "サーバー型だけ")
        XCTAssertFalse(TrialRules.showOpenBrowser(runJSON(port: nil)))
        XCTAssertEqual(TrialRules.serveURL(runJSON())?.absoluteString, "http://127.0.0.1:8000/")
        XCTAssertNil(TrialRules.serveURL(runJSON(port: 80)), "1024 未満は、開かない")
        XCTAssertNil(TrialRules.serveURL(runJSON(mode: "direct")))
    }

    func testRunsTabLabelShowsTheCountAndALiveMark() {
        XCTAssertEqual(TrialRules.runsTabLabel([]), "実行の記録")
        XCTAssertEqual(TrialRules.runsTabLabel([runJSON(status: "ok", finished: true)]), "実行の記録（1）")
        XCTAssertEqual(TrialRules.runsTabLabel([runJSON(), runJSON(status: "failed", finished: true)]), "実行の記録（2） ●")
        XCTAssertEqual(TrialRules.liveRun([runJSON(status: "ok", finished: true), runJSON()])?.status, "running")
        XCTAssertNil(TrialRules.liveRun([runJSON(status: "ok", finished: true)]))
        XCTAssertNil(TrialRules.liveRun([]))
    }

    func testRunLabelsAndLocalTime() {
        XCTAssertEqual(TrialRules.statusLabel("failed"), "失敗")
        XCTAssertEqual(TrialRules.cleanupLabel("leftover"), "片付けに失敗")
        XCTAssertEqual(TrialRules.stopReasonLabel("died"), "応答しなくなった")
        XCTAssertEqual(TrialRules.stopReasonLabel("unknown_x"), "unknown_x", "未知の値は、そのまま出す")
        let tokyo = TimeZone(identifier: "Asia/Tokyo")!
        XCTAssertEqual(TrialRules.localTime("2026-12-12T07:14:58.142470+00:00", timeZone: tokyo), "12/12 16:14")
        XCTAssertEqual(TrialRules.localTime("2026-12-12T07:14:58+00:00", timeZone: tokyo), "12/12 16:14")
        XCTAssertEqual(TrialRules.localTime("not a time", timeZone: tokyo), "not a time")
        XCTAssertEqual(TrialRules.localTime(nil), "")
    }

    func testShQuoteKeepsOneArgumentEvenWithQuotes() {
        XCTAssertEqual(TrialRules.shQuote("web --host 0.0.0.0"), "'web --host 0.0.0.0'")
        XCTAssertEqual(TrialRules.shQuote("it's"), "'it'\\''s'")
    }
}

/// 端末で開こうとした URL の記録
final class OpenRecorder {
    var urls: [URL] = []
}

final class TrialViewModelTests: XCTestCase {
    private func makeVM(_ core: FakeCore, opened: OpenRecorder = OpenRecorder(), executable: Bool = true) -> TrialViewModel {
        TrialViewModel(core: core, dbPath: nil,
                       opener: { opened.urls.append($0); return true },
                       isExecutable: { _ in executable },
                       keys: FakeKeys())
    }
    private func reply(_ core: FakeCore, add: (Bool, String)? = nil) {
        core.autoReply = { args in
            if args.contains("add") { return add ?? (true, addSample) }
            if args.contains("items") { return (true, itemsSample) }
            if args.contains("show") { return (true, showSample) }
            if args.contains("--summary-only") { return (true, "予定の表示") }
            return nil
        }
    }
    private func item() throws -> TrialListItem {
        try JSONDecoder().decode(TrialList.self, from: Data(itemsSample.utf8)).items[0]
    }

    // 評価（LLM）は、確認のあとに 1 回だけ
    func testEvalPreviewNeverRunsTheLLMAndConfirmRunsItOnce() throws {
        let core = FakeCore(); reply(core)
        let vm = makeVM(core)
        vm.prepareEval(try item())
        XCTAssertNotNil(vm.evalSheet)
        XCTAssertEqual(core.count(containing: "--summary-only"), 1)
        XCTAssertEqual(core.count(containing: "--yes"), 0, "予定の表示では、実行の指示を出さない")
        vm.confirmEval()
        vm.confirmEval() // 2 回続けて押しても
        XCTAssertEqual(core.count(containing: "--yes"), 1, "LLM を呼ぶのは 1 回だけ")
        XCTAssertEqual(vm.evalSheet?.running, true)
    }

    // 精査へ進む: 取得（LLM を呼ばない）→ 予定の確認 → 確認のあとだけ LLM。深さは、最後まで 2
    func testContinuingToDepth2FetchesFirstAndOnlyCallsTheLLMAfterConfirmation() throws {
        let core = FakeCore(); reply(core)
        let base = core.autoReply!
        core.autoReply = { args in args.contains("fetch") ? (true, "取得しました") : (args.contains("--yes") ? nil : base(args)) }
        let vm = makeVM(core)
        vm.continueToDepth2(try item())
        let fetch = core.calls.first(where: { $0.contains("fetch") })
        XCTAssertNotNil(fetch)
        XCTAssertTrue(fetch!.joined(separator: " ").contains("--depth 2"), "取得は、精査の深さで")
        XCTAssertEqual(core.count(containing: "--yes"), 0, "取得と予定の表示では、LLM を呼ばない")
        let preview = core.calls.first(where: { $0.contains("--summary-only") })
        XCTAssertNotNil(preview)
        XCTAssertTrue(preview!.joined(separator: " ").contains("--depth 2"))
        XCTAssertEqual(vm.evalSheet?.depth, 2)
        vm.confirmEval()
        let run = core.calls.first(where: { $0.contains("--yes") })
        XCTAssertNotNil(run)
        XCTAssertTrue(run!.joined(separator: " ").contains("--depth 2"), "確認のあとの評価も、深さ 2")
        XCTAssertEqual(core.count(containing: "--yes"), 1)
    }

    // 取得に失敗したら、評価の予定へ進まず、失敗を出す
    func testDepth2FetchFailureStopsBeforeThePlan() throws {
        let core = FakeCore(); reply(core)
        let base = core.autoReply!
        core.autoReply = { args in args.contains("fetch") ? (false, "boom") : base(args) }
        let vm = makeVM(core)
        vm.continueToDepth2(try item())
        XCTAssertNil(vm.evalSheet)
        XCTAssertNotNil(vm.banner)
        XCTAssertEqual(core.count(containing: "--summary-only"), 0)
        XCTAssertEqual(core.count(containing: "--yes"), 0)
    }

    // 一読は、今までどおり、深さを指定しない
    func testDepth1EvalNeverPassesADepth() throws {
        let core = FakeCore(); reply(core)
        let vm = makeVM(core)
        vm.prepareEval(try item())
        vm.confirmEval()
        XCTAssertEqual(core.count(containing: "--depth"), 0)
        XCTAssertEqual(vm.evalSheet?.depth, 1)
    }

    // 精査済みの再評価: 精査用の取得で更新を確かめて（--if-changed）、深さ 2 の予定を出す。一読・未評価は、取得しない
    func testReevaluatingAScrutinyItemRefetchesItsFilesFirst() throws {
        XCTAssertEqual([true, false, nil].map { TrialRules.reevaluationDepth(isDepth2: $0) }, [2, 1, 1])
        let core = FakeCore(); reply(core)
        let base = core.autoReply!
        core.autoReply = { args in args.contains("fetch") ? (true, "ok") : base(args) }
        let vm = makeVM(core)
        let target = try item()
        vm.detail = try JSONDecoder().decode(TrialDetail.self, from: Data(showSample.replacingOccurrences(of: #""evaluation":{"#, with: #""evaluation":{"depth":2,"#).utf8))
        vm.reevaluate(target)
        let fetch = try XCTUnwrap(core.calls.first(where: { $0.contains("fetch") })).joined(separator: " ")
        XCTAssertTrue(fetch.contains("--depth 2") && fetch.contains("--if-changed"), fetch)
        XCTAssertEqual(vm.evalSheet?.depth, 2)
        XCTAssertEqual(core.count(containing: "--yes"), 0)
    }

    // 一読の品目と、表示中の詳細が別の品目の場合は、取得せずに一読の予定を出す
    func testReevaluatingAGlanceItemOrAnotherItemsDetailDoesNotFetch() throws {
        let glance = showSample.replacingOccurrences(of: #""evaluation":{"#, with: #""evaluation":{"depth":1,"#)
        let other = showSample.replacingOccurrences(of: #""evaluation":{"#, with: #""evaluation":{"depth":2,"#)
        for (json, sameItem) in [(glance, true), (other, false)] {
            let core = FakeCore(); reply(core)
            let vm = makeVM(core)
            let target = try item()
            var detail = try JSONDecoder().decode(TrialDetail.self, from: Data(json.utf8))
            XCTAssertEqual(detail.item.item_id, target.item_id)
            if !sameItem {
                let changed = json.replacingOccurrences(of: #""item_id":\#(target.item_id)"#, with: #""item_id":999"#)
                detail = try JSONDecoder().decode(TrialDetail.self, from: Data(changed.utf8))
                XCTAssertEqual(detail.item.item_id, 999)
            }
            vm.detail = detail
            vm.reevaluate(target)
            XCTAssertEqual(core.count(containing: "fetch"), 0)
            XCTAssertEqual(core.count(containing: "--summary-only"), 1)
            XCTAssertEqual(vm.evalSheet?.depth, 1)
        }
    }

    // 精査済みの再評価で取得に失敗したら、予定を出さず、エラーを出す
    func testReevaluationStopsWhenTheFetchFails() throws {
        let core = FakeCore(); reply(core)
        let base = core.autoReply!
        core.autoReply = { args in args.contains("fetch") ? (false, "boom") : base(args) }
        let vm = makeVM(core)
        let target = try item()
        vm.detail = try JSONDecoder().decode(TrialDetail.self, from: Data(showSample.replacingOccurrences(of: #""evaluation":{"#, with: #""evaluation":{"depth":2,"#).utf8))
        vm.reevaluate(target)
        XCTAssertEqual(core.count(containing: "fetch"), 1)
        XCTAssertNil(vm.evalSheet)
        XCTAssertNotNil(vm.banner)
        XCTAssertEqual(core.count(containing: "--summary-only"), 0)
    }

    // core の JSON の、評価の深さ・コンポーネント・読んでいないファイルを、窓が読める。古い core（フィールドなし）は、一読として読む
    func testDetailDecodesDepthComponentsAndUnreadFiles() throws {
        let old = try JSONDecoder().decode(TrialDetail.self, from: Data(showSample.utf8))
        XCTAssertEqual(old.evaluation?.isDepth2, false)
        XCTAssertNil(old.evaluation?.components)
        XCTAssertNil(old.evaluation?.unread_config_files)
        let d2 = showSample.replacingOccurrences(of: #""evaluation":{"#, with: #""evaluation":{"depth":2,"components":[{"kind":"skill","name":"a","source":"skills/a/SKILL.md","quote":"q"}],"#)
        let two = try JSONDecoder().decode(TrialDetail.self, from: Data(d2.utf8))
        XCTAssertEqual(two.evaluation?.isDepth2, true)
        XCTAssertEqual(two.evaluation?.components?.map { $0.name }, ["a"])
        let d1 = showSample.replacingOccurrences(of: #""evaluation":{"#, with: #""evaluation":{"depth":1,"unread_config_files":[".mcp.json","skills/a/SKILL.md"],"#)
        let one = try JSONDecoder().decode(TrialDetail.self, from: Data(d1.utf8))
        XCTAssertEqual(one.evaluation?.isDepth2, false)
        XCTAssertEqual(one.evaluation?.unread_config_files, [".mcp.json", "skills/a/SKILL.md"])
    }

    func testConfirmWithoutASheetDoesNothing() {
        let core = FakeCore(); reply(core)
        makeVM(core).confirmEval()
        XCTAssertTrue(core.calls.isEmpty)
    }

    // 登録: 失敗した入力だけが残る
    func testAddKeepsOnlyTheRejectedInputs() {
        let core = FakeCore(); reply(core)
        let vm = makeVM(core)
        vm.openAdd(query: "o/ok bad url")
        vm.add()
        XCTAssertTrue(vm.showAdd, "一部でも失敗したら、パネルは閉じない")
        XCTAssertEqual(vm.urlText, "bad url")
        XCTAssertEqual(vm.addRejected.count, 1)
        XCTAssertTrue(vm.addRejected[0].contains("bad url"))
        XCTAssertTrue(vm.addRejected[0].contains("owner/repo"), "理由も出る")
        XCTAssertNil(vm.banner)
    }

    func testAddFailureKeepsAllInputAndShowsTheBannerEvenWithAnEmptyList() {
        let core = FakeCore(); reply(core, add: (false, "記録を保存できません"))
        let vm = makeVM(core)
        XCTAssertNil(vm.list, "一覧が空（初回）の状態")
        vm.urlText = "o/ok bad url"
        vm.add()
        XCTAssertEqual(vm.urlText, "o/ok bad url", "本体が失敗したら、入力は全部残る")
        XCTAssertNotNil(vm.banner, "理由の帯が出る（画面は、選択に関係なく、帯を最上部に出す）")
        XCTAssertEqual(vm.bannerFull, "記録を保存できません")
    }

    func testRemoveFailureKeepsTheSelectionAndTheBanner() throws {
        let core = FakeCore(); reply(core)
        let vm = makeVM(core)
        vm.reload()
        XCTAssertEqual(vm.selectedId, 1)
        core.autoReply = { args in args.contains("remove") ? (false, "外せません") : (args.contains("items") ? (true, itemsSample) : (args.contains("show") ? (true, showSample) : nil)) }
        vm.remove(try item())
        XCTAssertEqual(vm.selectedId, 1, "失敗したら、選択は、そのまま")
        XCTAssertNotNil(vm.detail, "詳細も、そのまま")
        XCTAssertNotNil(vm.banner)
    }

    // 端末を開くのは、検査を通ったファイルだけ
    func testRunInTerminalOpensOnlyAValidatedScript() throws {
        let good = "/Users/x/.mrtrial/launch/mrtrial-run-1-123.command"
        let rec = OpenRecorder()
        let core = FakeCore()
        let vm = makeVM(core, opened: rec)

        core.autoReply = { _ in (true, good) }
        vm.runInTerminal(try item(), index: 0)
        XCTAssertEqual(rec.urls, [URL(fileURLWithPath: good)], "正しい形だけ、開く")
        XCTAssertNil(vm.banner)
        XCTAssertEqual(core.calls.last, ["launch-script", "1", "--pick", "0"])

        core.autoReply = { _ in (true, "/tmp/evil.command") }
        vm.runInTerminal(try item(), index: 0)
        XCTAssertEqual(rec.urls.count, 1, "決まった名前を含まないファイルは、開かない")
        XCTAssertNotNil(vm.banner)

        let rec2 = OpenRecorder()
        let vm2 = makeVM(core, opened: rec2, executable: false)
        core.autoReply = { _ in (true, good) }
        vm2.runInTerminal(try item(), index: 0)
        XCTAssertTrue(rec2.urls.isEmpty, "実行権限が無ければ、開かない")
        XCTAssertNotNil(vm2.banner)

        let rec3 = OpenRecorder()
        let vm3 = makeVM(core, opened: rec3)
        core.autoReply = { _ in (false, good) }
        vm3.runInTerminal(try item(), index: 0)
        XCTAssertTrue(rec3.urls.isEmpty, "失敗終了なら、出力がパスに見えても、開かない")
    }

    // サーバー型: 入力を検査してから、端末を開く（承認は、端末）
    func testServeFormLaunchesOnlyWithValidInputAndPassesArgsAsOneToken() throws {
        let good = "/Users/x/.mrtrial/launch/mrtrial-run-1-123.command"
        let rec = OpenRecorder()
        let core = FakeCore()
        let vm = makeVM(core, opened: rec)
        core.autoReply = { _ in (true, good) }
        let it = try item()

        // 入力欄を開いていなければ、何も呼ばない
        vm.runServeInTerminal(it, index: 0)
        XCTAssertTrue(core.calls.isEmpty)

        vm.openServeForm(it, index: 0)
        // ポートが不正: 呼ばない・帯が出る
        vm.serveDraft?.portText = "80a"
        vm.runServeInTerminal(it, index: 0)
        XCTAssertTrue(core.calls.isEmpty && rec.urls.isEmpty)
        XCTAssertNotNil(vm.banner)
        // 別の入れ方の行の入力では、動かない
        vm.serveDraft?.portText = "8000"
        vm.runServeInTerminal(it, index: 1)
        XCTAssertTrue(core.calls.isEmpty)

        // 正しい入力: ハイフンで始まる引数も、1 つのトークンのまま渡る
        vm.serveDraft?.argsText = "--host 0.0.0.0 --no-browser"
        vm.runServeInTerminal(it, index: 0)
        XCTAssertEqual(core.calls.last, ["launch-script", "1", "--pick", "0", "--serve", "8000", "--serve-args=--host 0.0.0.0 --no-browser"])
        XCTAssertEqual(rec.urls, [URL(fileURLWithPath: good)])
        XCTAssertNil(vm.serveDraft, "端末を開いたら、入力欄は閉じる")

        // 引数が空なら、--serve-args を渡さない
        vm.openServeForm(it, index: 0)
        vm.serveDraft?.portText = "8000"
        vm.runServeInTerminal(it, index: 0)
        XCTAssertEqual(core.calls.last, ["launch-script", "1", "--pick", "0", "--serve", "8000"])
    }

    // 入力欄の最初の値: 前に応答があった入力 → README のポート → 空欄。別の品目の値は、入れない
    func testServeFormStartsFromThePreviousInputThenTheReadmePort() throws {
        let vm = makeVM(FakeCore())
        let it = try item()
        func open(_ hints: String, itemId: Int? = nil) throws -> [String] {
            var object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(showSample.utf8)) as? [String: Any])
            object["serve_hints"] = try JSONSerialization.jsonObject(with: Data(hints.utf8))
            if let itemId = itemId {
                var inner = try XCTUnwrap(object["item"] as? [String: Any])
                inner["item_id"] = itemId
                object["item"] = inner
            }
            vm.detail = try JSONDecoder().decode(TrialDetail.self, from: JSONSerialization.data(withJSONObject: object))
            vm.openServeForm(it, index: 0)
            return [vm.serveDraft?.portText ?? "-", vm.serveDraft?.argsText ?? "-"]
        }
        let previous = #"{"previous":{"port":9000,"args":"--host 0.0.0.0"},"ports":[8000,3000]}"#
        XCTAssertEqual(try open(previous), ["9000", "--host 0.0.0.0"])
        XCTAssertEqual(try open(#"{"previous":null,"ports":[8000,3000]}"#), ["8000", ""])
        XCTAssertEqual(try open(#"{"previous":null,"ports":[]}"#), ["", ""])
        XCTAssertEqual(try open(previous, itemId: it.item_id + 1), ["", ""], "別の品目の詳細は、使わない")
    }

    func testServeFormStaysOpenWhenTheTerminalCannotBeOpened() throws {
        let core = FakeCore()
        core.autoReply = { _ in (false, "boom") }
        let vm = makeVM(core)
        let it = try item()
        vm.openServeForm(it, index: 0)
        vm.serveDraft?.portText = "8000"
        vm.runServeInTerminal(it, index: 0)
        XCTAssertNotNil(vm.banner)
        XCTAssertNotNil(vm.serveDraft, "失敗したら、入力を残す")
        vm.cancelServeForm()
        XCTAssertNil(vm.serveDraft)
    }

    func testOpenInBrowserOpensOnlyForLiveReadyServeRuns() {
        let rec = OpenRecorder()
        let vm = makeVM(FakeCore(), opened: rec)
        vm.openInBrowser(runJSON())
        XCTAssertEqual(rec.urls, [URL(string: "http://127.0.0.1:8000/")!])
        vm.openInBrowser(runJSON(status: "ok", finished: true))
        vm.openInBrowser(runJSON(ready: false))
        vm.openInBrowser(runJSON(mode: "direct"))
        XCTAssertEqual(rec.urls.count, 1, "条件に合わないものは、開かない")
    }

    func testApprovalCommandForServeQuotesTheArgs() throws {
        let vm = makeVM(FakeCore())
        let it = try item()
        XCTAssertEqual(vm.approvalCommand(item: it, index: 0), "mrtrial run 1 --pick 0")
        let c = vm.approvalCommand(item: it, index: 0, serve: ServeSpec(port: 8000, args: "web --host 0.0.0.0 it's"))
        XCTAssertEqual(c, "mrtrial run 1 --pick 0 --serve 8000 --serve-args 'web --host 0.0.0.0 it'\\''s'")
    }

    func testRefreshDetailReloadsOnlyTheSelectedItemAndNotWhileBusy() throws {
        let core = FakeCore()
        reply(core)
        let vm = makeVM(core)
        vm.refreshDetail()
        XCTAssertEqual(core.count(containing: "show"), 0, "選んでいなければ、読まない")
        vm.reload()
        let before = core.count(containing: "show")
        XCTAssertEqual(before, 1)
        vm.refreshDetail()
        XCTAssertEqual(core.count(containing: "show"), before + 1)
        vm.busy = "取得中"
        vm.refreshDetail()
        XCTAssertEqual(core.count(containing: "show"), before + 1, "作業中は、読み直さない")
    }

    /// 端末での実行が終わって窓が前面に戻ったとき、一覧の「入る／動く」も新しい記録で読み直す（詳細だけだと、一覧が古いままになる）
    func testRefreshAllReloadsTheListToo_withoutDimmingItOrChangingTheSelection() throws {
        let core = FakeCore()
        reply(core)
        let vm = makeVM(core)
        vm.reload()
        vm.detailTab = .runs
        XCTAssertEqual(core.count(containing: "items"), 1)
        let shows = core.count(containing: "show")
        // 実行が成功した、新しい一覧
        let updated = itemsSample.replacingOccurrences(of: #""kind":"#, with: #""runs":[{"id":3,"status":"ok","mode":"direct","ready_ms":null}],"kind":"#)
        core.autoReply = { args in args.contains("items") ? (true, updated) : (args.contains("show") ? (true, showSample) : nil) }
        vm.refreshAll()
        XCTAssertEqual(core.count(containing: "items"), 2, "一覧も読み直す")
        XCTAssertEqual(core.count(containing: "show"), shows + 1, "詳細も読み直す")
        XCTAssertEqual(vm.list?.items.first?.runs?.first?.status, "ok", "一覧が、新しい記録になる")
        XCTAssertFalse(vm.loading, "一覧を薄く表示しない（ちらつかない）")
        XCTAssertEqual(vm.selectedId, 1); XCTAssertEqual(vm.detailTab, .runs, "選択もタブも変えない")
        vm.busy = "取得中"
        vm.refreshAll()
        XCTAssertEqual(core.count(containing: "items"), 2, "作業中は、読み直さない")
    }

    func testRefreshAllShowsABannerWhenTheListCannotBeRead() throws {
        let core = FakeCore()
        reply(core)
        let vm = makeVM(core)
        vm.reload()
        core.autoReply = { args in args.contains("items") ? (false, "壊れた") : nil }
        vm.refreshAll()
        XCTAssertEqual(vm.banner, "一覧を読み直せませんでした", "握りつぶさない")
        XCTAssertEqual(vm.list?.items.count, 1, "古い一覧は、そのまま残す")
        core.autoReply = { args in args.contains("items") ? (true, "これはJSONではない") : nil }
        vm.banner = nil
        vm.refreshAll()
        XCTAssertNotNil(vm.banner)
    }

    func testSelectingAnotherItemGoesBackToTheOverviewTab() throws {
        let core = FakeCore()
        reply(core)
        let vm = makeVM(core)
        vm.reload()
        vm.detailTab = .runs
        vm.select(1)
        XCTAssertEqual(vm.detailTab, .runs, "同じ品目を選び直しても、タブは、そのまま")
        vm.select(2)
        XCTAssertEqual(vm.detailTab, .overview, "別の品目では、概要に戻る")
    }
}

final class PlanAllowTests: XCTestCase {
    /// 画面に出す通信先と、起動・コピーに付く --allow が、同じコマンドから決まる
    func testLaunchAndCopyCarryTheDestinationsOfTheChosenCommand() throws {
        let json = String(showSample.dropLast()) + #","runs":[],"egress_tools":[{"name":"pip","hosts":["pypi.org"]},{"name":"npm","hosts":["registry.npmjs.org"]}]}"#
        let core = FakeCore()
        core.autoReply = { args in args.first == "launch-script" ? (true, "/x/r.command\n") : nil }
        let vm = TrialViewModel(core: core, dbPath: nil, opener: { _ in true }, isExecutable: { _ in true }, keys: FakeKeys())
        vm.detail = try JSONDecoder().decode(TrialDetail.self, from: Data(json.utf8))
        let item = TrialListItem(item_id: 1, session_id: 1, repo: "fixture/node-demo", url: "u", status: "evaluated", created_at: "",
                                 evaluated: true, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: nil)
        XCTAssertEqual(vm.planAllow(item: item, index: 3), ["pip"])
        XCTAssertTrue(vm.approvalCommand(item: item, index: 0).hasSuffix("run 1 --pick 0 --allow npm"))
        // 表示中の詳細と違う品目には、何も開けない
        let other = TrialListItem(item_id: 8, session_id: 1, repo: "o/other", url: "u", status: "evaluated", created_at: "",
                                  evaluated: true, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: nil)
        XCTAssertEqual(vm.planAllow(item: other, index: 3), [])
        XCTAssertFalse(vm.approvalCommand(item: other, index: 3).contains("--allow"))
        vm.runInTerminal(item, index: 3)
        XCTAssertEqual(core.calls.last, ["launch-script", "1", "--pick", "3", "--allow", "pip"])
        vm.busy = nil
        vm.runSampleInTerminal(item, index: 3)
        XCTAssertEqual(core.calls.last, ["launch-script", "1", "--pick", "3", "--allow", "pip", "--sample"])
    }
}
