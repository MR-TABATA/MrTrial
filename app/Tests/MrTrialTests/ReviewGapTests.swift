import XCTest
@testable import MrTrial

final class ReviewGapTests: XCTestCase {
    func testCRLFReadmeIsParsedLikeLF() {
        let lf = "# T\n\nfirst\n\n```\ncode\n```\n\nafter"
        XCTAssertEqual(ReadmeMarkdown.parse(lf.replacingOccurrences(of: "\n", with: "\r\n")), ReadmeMarkdown.parse(lf))
        XCTAssertEqual(ReadmeMarkdown.parse(lf).last, .paragraph("after"))
    }

    func testLocalNetworkNamesAreNotImageHosts() {
        XCTAssertNil(ReadmeMarkdown.imageURL("https://printer.local/a.png", repo: "o/r", sha: "abc"))
    }

    func testAnOldSuccessStillCountsAndARunningRunDecidesNothingByItself() {
        func mark(_ id: Int, _ mode: String, _ status: String, _ ready: Int?) -> TrialListItem.RunMark {
            TrialListItem.RunMark(id: id, mode: mode, status: status, ready_ms: ready)
        }
        // 新しい順。古い成功と新しい失敗: 一度でも入った・動いた記録があれば ✓
        let runs = [mark(2, "serve", "failed", nil), mark(1, "serve", "ok", 10)]
        XCTAssertEqual(TrialOverview.installs(runs), .yes(runId: 1))
        XCTAssertEqual(TrialOverview.works(runs), .yes(runId: 1))
        // 実行中で、まだ応答が無い: どちらも、まだ
        let live = [mark(3, "serve", "running", nil)]
        XCTAssertEqual(TrialOverview.installs(live), .untried)
        XCTAssertEqual(TrialOverview.works(live), .untried)
    }

    func testALicenseInASubfolderIsStillOnlyADocument() {
        XCTAssertTrue(TrialRules.readBasis(["README.md", "docs/LICENSE"]).narrow)
    }

    func testTheAppItselfIsNeverPickedAsTheCore() {
        let all: (String) -> Bool = { _ in true }
        XCTAssertNotEqual(CoreRunner.locateCore(env: ["MRTRIAL_CORE_PATH": "/x/mrtrial"], executable: "/x/MrTrial", exists: all)?.lowercased(), "/x/mrtrial")
        // 飛ばしたあとは、次の候補を返す
        let found = CoreRunner.locateCore(env: ["MRTRIAL_CORE_PATH": "/x/mrtrial"], executable: "/x/MrTrial",
                                          exists: { ["/x/mrtrial", "/opt/homebrew/bin/mrtrial"].contains($0) })
        XCTAssertEqual(found, "/opt/homebrew/bin/mrtrial")
    }

    func testRemovingTheSelectedItemMovesTheSelection() throws {
        func list(_ ids: [Int]) -> String {
            #"{"latest_session_id":1,"items":["# + ids.map { #"{"item_id":\#($0),"session_id":1,"repo":"o/r\#($0)","url":"u","status":"added","created_at":"","evaluated":false}"# }.joined(separator: ",") + "]}"
        }
        var ids = [1, 2]
        let core = FakeCore()
        core.autoReply = { args in
            if args.contains("remove") { ids.removeAll { String($0) == args.last }; return (true, "") }
            return (true, args.contains("items") ? list(ids) : "{}")
        }
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.reload()
        XCTAssertEqual(vm.selectedId, 1)
        vm.remove(try XCTUnwrap(vm.list?.items.first))
        XCTAssertEqual(vm.selectedId, 2)
    }

    func testSearchHidesTheCurrentItemWhateverTheCase() {
        let core = FakeCore()
        core.autoReply = { args in
            if args.contains("search") {
                return (true, #"{"items":[{"repo":"OWNER/Tool","url":"u","stars":1,"language":null,"description":null,"updated_at":"","registered":true}]}"#)
            }
            return (true, args.contains("items") ? #"{"latest_session_id":1,"items":[{"item_id":1,"session_id":1,"repo":"owner/tool","url":"u","status":"added","created_at":"","evaluated":false}]}"# : "{}")
        }
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.reload()
        vm.openAdd(query: "words")
        vm.submitAdd()
        XCTAssertEqual(vm.searchResults?.count, 0)
    }

    func testOnlyHTTPSGitHubPagesAreOpened() {
        let rec = OpenRecorder()
        let vm = TrialViewModel(core: FakeCore(), dbPath: nil, opener: { rec.urls.append($0); return true }, keys: FakeKeys())
        func open(_ url: String) {
            vm.openOnGitHub(TrialListItem(item_id: 1, session_id: 1, repo: "o/r", url: url, status: "added", created_at: "",
                                          evaluated: false, kind: nil, summary: nil, injection_level: nil, problem: nil))
        }
        for bad in ["http://github.com/o/r", "https://github.com.evil.example/o/r", "https://evil.example/github.com", "file:///Applications", ""] { open(bad) }
        XCTAssertTrue(rec.urls.isEmpty, "\(rec.urls)")
        open("https://github.com/o/r")
        XCTAssertEqual(rec.urls.map(\.absoluteString), ["https://github.com/o/r"])
    }

    func testBrowserPortBoundary() throws {
        func run(_ port: Int) throws -> TrialDetail.Run {
            try JSONDecoder().decode(TrialDetail.Run.self, from: Data(#"{"cleanup":"pending","commands":[],"container":"c","error":null,"finished_at":null,"id":1,"image":"i","mode":"serve","published_port":\#(port),"ready_ms":1,"server_log_tail":null,"started_at":null,"status":"running","stop_reason":null}"#.utf8))
        }
        XCTAssertNil(TrialRules.serveURL(try run(1023)))
        XCTAssertNotNil(TrialRules.serveURL(try run(1024)))
    }

    func testImageDownloadStopsAtTheLimitAndAcceptsOnlyOK() async {
        final class Stub: URLProtocol {
            override class func canInit(with request: URLRequest) -> Bool { true }
            override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
            override func stopLoading() {}
            override func startLoading() {
                let status = request.url!.lastPathComponent == "missing" ? 404 : 200
                let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
                client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
                for _ in 0..<4 { client?.urlProtocol(self, didLoad: Data(repeating: 1, count: 100)) }
                client?.urlProtocolDidFinishLoading(self)
            }
        }
        let c = URLSessionConfiguration.ephemeral
        c.protocolClasses = [Stub.self]
        func get(_ name: String, _ max: Int) async -> Data? {
            await CappedDownload.get(URL(string: "https://example.invalid/\(name)")!, maxBytes: max, configuration: c)
        }
        let whole = await get("a", 400)
        let over = await get("a", 399)
        let missing = await get("missing", 400)
        XCTAssertEqual(whole?.count, 400)
        XCTAssertNil(over)
        XCTAssertNil(missing)
    }

    // core の `show --format json` の、今の欄を全部持つ形（架空の品目）。追加の欄が無い形は、TrialTests の showSample
    func testDecodesEveryFieldCoreEmitsToday() throws {
        let json = #"{"item":{"item_id":1,"session_id":1,"repo":"o/r","url":"https://github.com/o/r","status":"evaluated","created_at":"x"},"fetch":{"fetched_at":"x","ref_sha":"a","default_branch":"main","description":null,"license":null,"bytes":1,"truncated":false,"files":[{"path":"README.md","bytes":1}],"skipped":[{"path":"p","reason":"r"}],"tree_truncated":false},"refetched_after_evaluation":false,"evaluation":{"version":2,"created_at":"x","model":"m","cost_usd":0.1,"duration_ms":1,"kind":"app","summary":"S","features":["f"],"start_needs":["n"],"platforms":["macOS"],"injection":{"level":"none","findings":[]},"risks":[{"kind":"network","note":"n","source":"s","quote":"q"}],"requires":{"runtimes":[],"services":[],"env_vars":[],"notes":[]},"unknowns":["u"],"plan":[]},"problem":null,"last_error":null,"history":[{"version":2,"created_at":"x","ok":true,"injection_level":"none","cost_usd":0.1,"error":null}],"runs":[],"serve_hints":{"previous":{"port":8000,"args":"--host 0.0.0.0"},"ports":[8000]},"readmes":[{"path":"README.md","japanese":false,"text":"t"}],"translations":[{"path":"README.md","lang":"ja","text":"訳"}],"similar_query":"topic:x"}"#
        let d = try JSONDecoder().decode(TrialDetail.self, from: Data(json.utf8))
        XCTAssertEqual(d.evaluation?.summary, "S")
        XCTAssertEqual(d.evaluation?.features, ["f"])
        XCTAssertEqual(d.serve_hints?.previous?.args, "--host 0.0.0.0")
        XCTAssertEqual(d.translations?.first?.text, "訳")
        XCTAssertEqual(d.similar_query, "topic:x")
    }
}
