import XCTest
@testable import MrTrial

/// 本物のキーチェーンに触れない置き場
final class FakeKeys: APIKeyStore {
    var key: String?
    var reads = 0
    var failure: Error?
    init(_ key: String? = "sk-ant-test-0123456789abcdef") { self.key = key }
    func exists() -> Bool { key != nil }
    var readFailure: Error?
    func read() throws -> String? { reads += 1; if let f = readFailure { throw f }; return key }
    func save(_ k: String) throws { if let f = failure { throw f }; key = k }
    func delete() throws { if let f = failure { throw f }; key = nil }
}

final class APIKeyTests: XCTestCase {
    private let good = "sk-ant-api03-abcdefghijklmnop"

    private func makeVM(_ keys: FakeKeys, core: FakeCore = FakeCore()) -> TrialViewModel {
        TrialViewModel(core: core, dbPath: nil, keys: keys)
    }

    func testRegisterUpdateAndDelete() {
        let keys = FakeKeys(nil)
        let vm = makeVM(keys)
        XCTAssertTrue(vm.needsAPIKey)
        XCTAssertTrue(vm.saveAPIKey("  \(good)\n"))
        XCTAssertEqual(keys.key, good)
        XCTAssertFalse(vm.needsAPIKey)
        XCTAssertTrue(vm.saveAPIKey(good + "2"))
        XCTAssertEqual(keys.key, good + "2")
        vm.deleteAPIKey()
        XCTAssertNil(keys.key)
        XCTAssertTrue(vm.needsAPIKey)
    }

    func testBadInputIsNotSavedAndTheOldKeyStays() {
        let keys = FakeKeys(good)
        let vm = makeVM(keys)
        for bad in ["", "short", "sk-ant-abc defghijklmnopqrstu", "sk-ant-あいうえおかきくけこさしすせそたち", String(repeating: "a", count: 401)] {
            XCTAssertFalse(vm.saveAPIKey(bad), bad)
            XCTAssertNotNil(vm.apiKeyError)
            XCTAssertEqual(keys.key, good)
        }
    }

    func testSaveFailureIsShownAndTheOldKeyStays() {
        let keys = FakeKeys(good)
        keys.failure = APIKeyError(message: "保存できない")
        let vm = makeVM(keys)
        XCTAssertFalse(vm.saveAPIKey(good + "new"), "失敗なら false（画面は、入力欄を消さない）")
        XCTAssertEqual(vm.apiKeyError, "保存できない")
        XCTAssertEqual(keys.key, good)
    }

    func testRegisteredKeyRunsEvalAndTranslate() throws {
        let core = FakeCore()
        core.autoReply = { args in (true, args.contains("--summary-only") ? "予定" : "{}") }
        let vm = makeVM(FakeKeys(good), core: core)
        let item = try JSONDecoder().decode(TrialList.self, from: Data(itemsSample.utf8)).items[0]
        vm.prepareEval(item)
        vm.confirmEval()
        vm.translate(item)
        XCTAssertEqual(core.calls.filter { $0.contains("--yes") }.map { $0.first }, ["eval", "translate"])
    }

    func testReadingSeparatesNotRegisteredFromFailure() throws {
        XCTAssertNil(try KeychainAPIKeyStore.key(status: errSecItemNotFound, item: nil))
        for status in [errSecAuthFailed, errSecUserCanceled, errSecInteractionNotAllowed] {
            XCTAssertThrowsError(try KeychainAPIKeyStore.key(status: status, item: nil), "\(status)")
        }
        XCTAssertThrowsError(try KeychainAPIKeyStore.key(status: errSecSuccess, item: nil))
    }

    func testReadFailureShowsTheReasonAndDoesNotStartTheCore() {
        let keys = FakeKeys(good)
        keys.readFailure = APIKeyError(message: "アクセスが拒否されました")
        // core が起動したら、/bin/echo は成功して、引数を返す
        let runner = CoreRunner(keys: keys, binary: { "/bin/echo" })
        let done = expectation(description: "completion")
        runner.run(args: ["eval", "1", "--yes"]) { ok, out in
            XCTAssertFalse(ok)
            XCTAssertEqual(out, "アクセスが拒否されました")
            done.fulfill()
        }
        wait(for: [done], timeout: 5)
    }

    /// 本物のキーチェーン。試験専用の名前だけを使い、終わったら消す
    func testKeychainRegisterOverwriteReadAndDelete() throws {
        let store = KeychainAPIKeyStore(service: "com.hitoshi.mrtrial.test-\(UUID().uuidString)")
        addTeardownBlock { try? store.delete() }
        XCTAssertFalse(store.exists())
        XCTAssertNil(try store.read())
        try store.save(good)
        XCTAssertTrue(store.exists())
        XCTAssertEqual(try store.read(), good)
        try store.save(good + "2")
        XCTAssertEqual(try store.read(), good + "2")
        try store.delete()
        XCTAssertFalse(store.exists())
        XCTAssertNil(try store.read())
        XCTAssertNoThrow(try store.delete(), "もう一度の削除も、成功する")
    }

    func testStoreFailureIsShown() {
        let keys = FakeKeys(good)
        keys.failure = APIKeyError(message: "boom")
        let vm = makeVM(keys)
        vm.deleteAPIKey()
        XCTAssertEqual(vm.apiKeyError, "boom")
        XCTAssertTrue(vm.hasAPIKey)
    }

    func testWithoutAKeyTheLLMIsNotCalled() throws {
        let core = FakeCore()
        core.autoReply = { _ in (true, "予定") }
        let vm = makeVM(FakeKeys(nil), core: core)
        let item = try JSONDecoder().decode(TrialList.self, from: Data(itemsSample.utf8)).items[0]
        vm.prepareEval(item)
        vm.confirmEval()
        XCTAssertNil(vm.evalSheet)
        XCTAssertTrue(vm.showAPIKey)
        vm.translate(item)
        XCTAssertEqual(core.count(containing: "--yes"), 0)
    }

    func testOnlyLLMCallsGetTheRegisteredKey() throws {
        let parent = ["ANTHROPIC_API_KEY": "from-the-shell", "HOME": "/h"]
        let keys = FakeKeys(good)
        for args in [["items"], ["eval", "1", "--summary-only"], ["show", "1"], ["launch-script", "1"]] {
            XCTAssertNil(try CoreRunner.coreEnvironment(parent, args: args, keys: keys)["ANTHROPIC_API_KEY"], "\(args)")
        }
        XCTAssertEqual(keys.reads, 0, "LLM を呼ばない指示では、キーを読まない")
        for args in [["eval", "1", "--yes"], ["--db", "x", "translate", "1", "--yes"]] {
            XCTAssertEqual(try CoreRunner.coreEnvironment(parent, args: args, keys: keys)["ANTHROPIC_API_KEY"], good)
        }
        XCTAssertNil(try CoreRunner.coreEnvironment(parent, args: ["eval", "1", "--yes"], keys: FakeKeys(nil))["ANTHROPIC_API_KEY"], "削除したら、親の環境のキーも使わない")
    }
}
