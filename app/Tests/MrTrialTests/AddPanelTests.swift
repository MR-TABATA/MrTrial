import XCTest
@testable import MrTrial

final class AddPanelTests: XCTestCase {
    private func make() -> (FakeCore, TrialViewModel) {
        let core = FakeCore()
        core.autoReply = { args in
            if args.contains("search") {
                return (true, #"{"items":[{"repo":"o/new","url":"https://github.com/o/new","stars":1,"language":null,"description":null,"updated_at":"","registered":false}]}"#)
            }
            if args.contains("add") {
                return (true, #"{"session_id":1,"added":[{"item_id":7,"repo":"o/new","kind":"new","session_id":1}],"rejected":[]}"#)
            }
            return (true, #"{"latest_session_id":1,"items":[]}"#)
        }
        return (core, TrialViewModel(core: core, dbPath: nil, keys: FakeKeys()))
    }

    func testWordsSearchAndRepoNamesRegisterAndClose() {
        let (core, vm) = make()
        vm.openAdd(query: "topic:a topic:b")
        vm.submitAdd()
        XCTAssertEqual(core.calls.last?.suffix(2), ["search", "--query=topic:a topic:b"])
        XCTAssertEqual(vm.searchResults?.map(\.repo), ["o/new"])
        XCTAssertTrue(vm.showAdd)
        XCTAssertEqual(core.count(containing: "add"), 0)

        vm.urlText = "o/new"
        vm.submitAdd()
        XCTAssertEqual(core.count(containing: "add"), 1)
        XCTAssertFalse(vm.showAdd)
    }

    func testPanelIsSmallUntilThereIsSomethingToShow() {
        let (_, vm) = make()
        vm.openAdd()
        XCTAssertFalse(vm.addPanelExpanded)
        vm.urlText = "words"
        vm.submitAdd()
        XCTAssertTrue(vm.addPanelExpanded)
        vm.openAdd(query: "topic:a")
        XCTAssertTrue(vm.addPanelExpanded)
        vm.openAdd()
        XCTAssertFalse(vm.addPanelExpanded)
    }

    private let twoItems = #"{"latest_session_id":1,"items":[{"item_id":1,"session_id":1,"repo":"a/one","url":"u","status":"added","created_at":"","evaluated":false},{"item_id":2,"session_id":1,"repo":"b/two","url":"u","status":"added","created_at":"","evaluated":false}]}"#

    private func withTwoItems(search: (Bool, String)) -> (FakeCore, TrialViewModel) {
        let core = FakeCore()
        let list = twoItems
        core.autoReply = { args in
            if args.contains("search") { return search }
            if args.contains("add") {
                return (true, #"{"session_id":1,"added":[{"item_id":7,"repo":"o/new","kind":"new","session_id":1}],"rejected":[]}"#)
            }
            if args.contains("items") { return (true, list) }
            return (true, "{}")
        }
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.reload()
        return (core, vm)
    }

    private let hits = #"{"items":[{"repo":"a/one","url":"https://github.com/a/one","stars":1,"language":null,"description":null,"updated_at":"","registered":true},{"repo":"o/new","url":"https://github.com/o/new","stars":1,"language":null,"description":null,"updated_at":"","registered":false}]}"#

    func testAddingFromResultsOrRemovingAnotherItemKeepsTheSelection() throws {
        let (_, vm) = withTwoItems(search: (true, hits))
        vm.select(2)
        vm.openAdd(query: "words")
        vm.submitAdd()
        vm.add(hit: try XCTUnwrap(vm.searchResults?.last))
        XCTAssertEqual(vm.selectedId, 2)
        vm.select(1)
        vm.remove(try XCTUnwrap(vm.list?.items.last))
        XCTAssertEqual(vm.selectedId, 1)
    }

    func testSearchHidesTheCurrentItemAndAFailureClearsTheOldResults() {
        var reply = (true, hits)
        let core = FakeCore()
        let list = twoItems
        core.autoReply = { args in
            if args.contains("search") { return reply }
            if args.contains("items") { return (true, list) }
            return (true, "{}")
        }
        let vm = TrialViewModel(core: core, dbPath: nil, keys: FakeKeys())
        vm.reload()
        vm.select(1)
        for (ok, out, shown) in [(false, "1 分に 10 回までです", "1 分に 10 回までです"), (true, "{broken", "{broken"), (false, "", "検索できませんでした")] {
            reply = (true, hits)
            vm.openAdd(query: "words")
            vm.submitAdd()
            XCTAssertEqual(vm.searchResults?.map(\.repo), ["o/new"], "選んでいる品目は、結果に出さない")
            reply = (ok, out)
            vm.search()
            XCTAssertNil(vm.searchResults)
            XCTAssertEqual(vm.searchError, shown)
        }
    }

    func testAddingFromResultsKeepsThePanelAndTheQueryAndMarksTheHit() throws {
        let (core, vm) = make()
        vm.openAdd(query: "words")
        vm.submitAdd()
        vm.add(hit: try XCTUnwrap(vm.searchResults?.first))
        XCTAssertTrue(vm.showAdd)
        XCTAssertEqual(vm.urlText, "words")
        XCTAssertEqual(vm.searchResults?.first?.registered, true)
        XCTAssertEqual(core.calls.first { $0.contains("add") }?.last, "https://github.com/o/new")
    }
}
