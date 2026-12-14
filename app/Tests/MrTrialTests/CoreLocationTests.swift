import XCTest
@testable import MrTrial

final class CoreLocationTests: XCTestCase {
    /// 本物のファイルで確かめる（大文字と小文字を区別しないディスクで、本体に当たらないこと）
    private func tree(_ files: [String]) throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("mrtrial-locate-\(UUID().uuidString)")
        for f in files {
            let u = root.appendingPathComponent(f)
            try FileManager.default.createDirectory(at: u.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data().write(to: u)
        }
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return root
    }

    func testSourceBuildFindsTheRustBinaryNotTheAppItself() throws {
        let root = try tree(["app/.build/release/MrTrial", "target/release/mrtrial"])
        let exe = root.appendingPathComponent("app/.build/release/MrTrial").path
        XCTAssertEqual(CoreRunner.locateCore(env: [:], executable: exe), root.appendingPathComponent("target/release/mrtrial").path)
        let alone = try tree(["app/.build/release/MrTrial"])
        let found = CoreRunner.locateCore(env: [:], executable: alone.appendingPathComponent("app/.build/release/MrTrial").path)
        XCTAssertFalse(found?.hasPrefix(alone.path) ?? false, found ?? "")
    }

    func testBundleUsesTheHelperAndTheEnvironmentWins() throws {
        let root = try tree(["MrTrial.app/Contents/MacOS/MrTrial", "MrTrial.app/Contents/Helpers/mrtrial", "other/mrtrial"])
        let exe = root.appendingPathComponent("MrTrial.app/Contents/MacOS/MrTrial").path
        XCTAssertEqual(CoreRunner.locateCore(env: [:], executable: exe), root.appendingPathComponent("MrTrial.app/Contents/Helpers/mrtrial").path)
        let forced = root.appendingPathComponent("other/mrtrial").path
        XCTAssertEqual(CoreRunner.locateCore(env: ["MRTRIAL_CORE_PATH": forced], executable: exe), forced)
    }
}
