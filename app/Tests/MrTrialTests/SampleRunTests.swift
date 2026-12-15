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
}
