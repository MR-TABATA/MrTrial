import XCTest
@testable import MrTrial

final class SampleRunTests: XCTestCase {
    private let item = TrialListItem(item_id: 7, session_id: 1, repo: "o/r", url: "u", status: "evaluated", created_at: "",
                                     evaluated: true, kind: nil, summary: nil, injection_level: nil, problem: nil, runs: nil)

    func testTheSampleButtonAsksForASampleRun() {
        let core = FakeCore()
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.runSampleInTerminal(item, index: 2)
        XCTAssertEqual(core.calls, [["launch-script", "7", "--pick", "2", "--sample"]])
    }

    func testOnlyPlainResultFilesAreOpened() throws {
        let root = FileManager.default.temporaryDirectory.standardizedFileURL.appendingPathComponent("mrtrial-open-\(UUID().uuidString)")
        let results = root.appendingPathComponent("sample-runs/1/results")
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: results, withIntermediateDirectories: true)
        try "x".write(to: results.appendingPathComponent("a.md"), atomically: true, encoding: .utf8)
        try FileManager.default.createSymbolicLink(at: results.appendingPathComponent("link.md"), withDestinationURL: URL(fileURLWithPath: "/etc/hosts"))

        var opened: [URL] = []
        let vm = TrialViewModel(core: FakeCore(), dbPath: nil, opener: { opened.append($0); return true }, keys: FakeKeys())
        let sample = TrialDetail.Run.Sample(input_kind: "pdf", dir: results.path, files: [], skipped: [])
        vm.openResultFile(sample, name: "a.md")
        XCTAssertEqual(opened.map(\.lastPathComponent), ["a.md"])
        XCTAssertNil(vm.banner)
        for bad in ["link.md", "missing.md"] {
            vm.banner = nil
            vm.openResultFile(sample, name: bad)
            XCTAssertNotNil(vm.banner, bad)
        }
        XCTAssertEqual(opened.count, 1, "リンクと、無いファイルは開かない")
        vm.banner = nil
        vm.openResults(TrialDetail.Run.Sample(input_kind: "pdf", dir: root.appendingPathComponent("sample-runs/9/results").path, files: [], skipped: []))
        XCTAssertNotNil(vm.banner, "無いフォルダ")
        XCTAssertEqual(opened.count, 1)
    }

    /// core（render_item_json の runs）が出す形の JSON を、そのまま読める。項目名や型がずれると、ここで落ちる
    private func runJSON(sample: String) -> Data {
        Data("""
        {"sample": \(sample), "id": 3, "status": "failed", "mode": "sample", "image": "python:3.12", "container": "mrtrial-3",
         "started_at": "2026-12-16T00:00:00Z", "finished_at": "2026-12-16T00:00:09Z", "cleanup": "deleted",
         "error": "出力を写せませんでした: x", "published_port": null, "ready_ms": null, "stop_reason": null, "server_log_tail": null,
         "commands": [{"seq": 0, "display": "pip install conv", "exit_code": 0, "timed_out": false, "duration_ms": 12, "stdout_tail": "", "stderr_tail": ""}]}
        """.utf8)
    }

    func testDecodesTheSampleResultTheCoreEmitsWithPreviewAndCopyError() throws {
        let sample = """
        {"copy_error": "権限がありません", "input_kind": "pdf", "dir": "/x/sample-runs/3/results",
         "files": [{"name": "result.md", "bytes": 6, "preview": "# done"}, {"name": "pic.png", "bytes": 10, "preview": null}],
         "skipped": ["run.command"]}
        """
        let r = try JSONDecoder().decode(TrialDetail.Run.self, from: runJSON(sample: sample))
        let s = try XCTUnwrap(r.sample)
        XCTAssertEqual(s.copy_error, "権限がありません")
        XCTAssertEqual(s.input_kind, "pdf")
        XCTAssertEqual(s.dir, "/x/sample-runs/3/results")
        XCTAssertEqual(s.files.map(\.name), ["result.md", "pic.png"])
        XCTAssertEqual(s.files[0].preview, "# done")
        XCTAssertNil(s.files[1].preview, "プレビューの無いファイル（null）")
        XCTAssertEqual(s.files[0].bytes, 6)
        XCTAssertEqual(s.skipped, ["run.command"])
        XCTAssertEqual(r.commands.first?.display, "pip install conv")
    }

    func testDecodesAnOlderSampleResultWithoutPreviewOrCopyError() throws {
        // 古い core の出力: files の preview も、copy_error も、キーごと無い
        let sample = """
        {"input_kind": "text", "dir": "/x/results", "files": [{"name": "a.txt", "bytes": 2}], "skipped": []}
        """
        let r = try JSONDecoder().decode(TrialDetail.Run.self, from: runJSON(sample: sample))
        let s = try XCTUnwrap(r.sample)
        XCTAssertNil(s.copy_error)
        XCTAssertNil(s.files[0].preview)
        XCTAssertEqual(s.files[0].name, "a.txt")
        // 見本の無い実行（sample が null）も読める
        XCTAssertNil(try JSONDecoder().decode(TrialDetail.Run.self, from: runJSON(sample: "null")).sample)
    }
}
