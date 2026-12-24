import XCTest
@testable import MrTrial

final class TrialOverviewTests: XCTestCase {
    private func run(_ id: Int, mode: String = "direct", status: String = "ok", ready: Int? = nil) -> TrialDetail.Run {
        TrialDetail.Run(sample: nil, id: id, status: status, mode: mode, image: "i", container: "c", started_at: nil, finished_at: nil,
                        cleanup: "deleted", error: nil, published_port: nil, ready_ms: ready, stop_reason: nil,
                        server_log_tail: nil, commands: [])
    }

    func testVerdictsComeOnlyFromRuns() {
        XCTAssertEqual(TrialOverview.installs([TrialDetail.Run]()), .untried)
        XCTAssertEqual(TrialOverview.works([TrialDetail.Run]()), .untried)
        // 入れただけ: 入る ✓、動くは、まだ
        XCTAssertEqual(TrialOverview.installs([run(1)]), .yes(runId: 1))
        XCTAssertEqual(TrialOverview.works([run(1)]), .untried)
        // 応答したサーバー: 両方 ✓
        let served = [run(3, mode: "serve", ready: 900), run(2, status: "failed")]
        XCTAssertEqual(TrialOverview.installs(served), .yes(runId: 3))
        XCTAssertEqual(TrialOverview.works(served), .yes(runId: 3))
        XCTAssertEqual(TrialOverview.installs([run(4, status: "failed")]), .failed(runId: 4))
        XCTAssertEqual(TrialOverview.works([run(5, mode: "serve", status: "failed", ready: 10)]), .failed(runId: 5))
        XCTAssertEqual(TrialOverview.installs([run(6, status: "aborted")]), .untried)
    }

    func testListRowShowsVerdictsInsteadOfEvaluated() {
        func item(_ status: String, evaluated: Bool, runs: [TrialListItem.RunMark]? = nil) -> TrialListItem {
            TrialListItem(item_id: 1, session_id: 1, repo: "o/r", url: "u", status: status, created_at: "",
                          evaluated: evaluated, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: runs)
        }
        XCTAssertEqual(TrialOverview.listLabel(item("fetched", evaluated: false)), TrialStatus.label("fetched"))
        XCTAssertEqual(TrialOverview.listLabel(item("evaluated", evaluated: true)), TrialStatus.label("evaluated"), "何も試していなければ、状態の名前")
        let direct = TrialListItem.RunMark(id: 1, mode: "direct", status: "ok", ready_ms: nil)
        XCTAssertEqual(TrialOverview.listLabel(item("evaluated", evaluated: true, runs: [direct])), "インストール ✓　動作")
        let bad = TrialListItem.RunMark(id: 2, mode: "serve", status: "failed", ready_ms: nil)
        XCTAssertEqual(TrialOverview.listLabel(item("evaluated", evaluated: true, runs: [bad])), "インストール ✗　動作 ✗")
    }

    func testComponentSummaryCountsByKindInAFixedOrder() {
        func c(_ k: String) -> TrialDetail.Evaluation.Component {
            try! JSONDecoder().decode(TrialDetail.Evaluation.Component.self, from: Data(#"{"kind":"\#(k)","name":"n","source":"s"}"#.utf8))
        }
        XCTAssertEqual(TrialOverview.componentSummary([c("mcp_server"), c("skill"), c("skill")]), "スキル 2・MCP サーバー 1")
        XCTAssertEqual(TrialOverview.componentSummary([c("hook"), c("weird"), c("other")]), "フック 1・その他 2", "知らない種類は、その他に数える")
        XCTAssertEqual(TrialOverview.componentSummary([]), "")
        XCTAssertEqual(["mcp_server", "skill", "weird"].map(TrialOverview.componentLabel), ["MCP サーバー", "スキル", "その他"])
        XCTAssertEqual(["hook", "network"].map(TrialOverview.isHeavyRisk), [true, false])
    }

    func testExplainSpeaksOnlyAboutKnownForms() {
        XCTAssertTrue(TrialOverview.explain("uvx syncvey")!.contains("そのまま実行"))
        XCTAssertTrue(TrialOverview.explain("pip install x")!.contains("起動はしません"))
        XCTAssertNil(TrialOverview.explain("make all"))
        XCTAssertNil(TrialOverview.explain("uvx"))
    }

    func testListWidthStaysInTheWindow() {
        XCTAssertEqual(TrialRules.listWidth(stored: 0, initial: 326, total: 1180), 326)
        XCTAssertEqual(TrialRules.listWidth(stored: 100, initial: 326, total: 1180), 220)
        XCTAssertEqual(TrialRules.listWidth(stored: 900, initial: 326, total: 1180), 600)
        XCTAssertEqual(TrialRules.listWidth(stored: 600, initial: 326, total: 760), 300)
        XCTAssertEqual(TrialRules.listWidth(stored: 0, initial: 326, total: 500), 220)
    }

    func testInputIsRegistrationOrSearch() {
        for r in [["o/r"], ["https://github.com/o/r"], ["github.com/o/r", "a/b.c"], ["https://gitlab.com/o/r"]] {
            XCTAssertTrue(TrialRules.isRegistration(r), "\(r)")
        }
        for s in [[], ["markdown"], ["topic:cli"], ["markdown", "editor"], ["o/r", "editor"], ["a/b/c"]] {
            XCTAssertFalse(TrialRules.isRegistration(s), "\(s)")
        }
    }

    /// 画面に見せる検索語と、実際に送る検索語は、同じもの（見せたものと違うものを送らない）
    func testReviewQueryShownIsTheQuerySent() {
        for ja in [true, false] {
            let q = TrialRules.reviewQuery(repo: "anomalyco/opencode", japanese: ja)!
            let u = TrialRules.reviewSearchURL(repo: "anomalyco/opencode", japanese: ja)!
            XCTAssertEqual(URLComponents(url: u, resolvingAgainstBaseURL: false)?.queryItems?.first?.value, q)
        }
        XCTAssertEqual(TrialRules.reviewQuery(repo: "anomalyco/opencode", japanese: true), "\"opencode\" anomalyco 使ってみた 評判")
        XCTAssertNil(TrialRules.reviewQuery(repo: "bad", japanese: false))
    }

    func testReviewSearchURL() {
        let u = TrialRules.reviewSearchURL(repo: "anomalyco/opencode", japanese: false)!
        XCTAssertEqual(u.host, "www.google.com")
        XCTAssertEqual(URLComponents(url: u, resolvingAgainstBaseURL: false)?.queryItems?.first?.value, "\"opencode\" anomalyco review")
        XCTAssertNil(TrialRules.reviewSearchURL(repo: "bad", japanese: true))
    }

    func testLeadAndRiskOrder() {
        XCTAssertEqual(TrialOverview.lead("一。二。三。", sentences: 2).0, "一。二。")
        XCTAssertTrue(TrialOverview.lead("一。二。三。", sentences: 2).1)
        XCTAssertFalse(TrialOverview.lead("一。二。", sentences: 2).1)
        XCTAssertFalse(TrialOverview.lead("no period", sentences: 1).1)
        XCTAssertEqual(TrialOverview.lead("Uses v1.2 files. For developers. More.", sentences: 2).0, "Uses v1.2 files. For developers.")
        let r = ["network", "other", "hook", "credentials"].map { TrialDetail.Evaluation.Risk(kind: $0, note: $0, source: "", quote: "") }
        XCTAssertEqual(TrialOverview.sortedRisks(r).map(\.kind), ["hook", "credentials", "network", "other"])
    }
}
