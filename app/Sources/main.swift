import SwiftUI
import AppKit

extension Notification.Name {
    /// メニューから、API キーの画面を開く
    static let openAPIKey = Notification.Name("com.hitoshi.mrtrial.openAPIKey")
}

class AppDelegate: NSObject, NSApplicationDelegate {
    var window: NSWindow!

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.appearance = NSAppearance(named: .darkAqua)  // ダーク・コンソール: 外観は暗いまま固定

        setupMainMenu()

        let contentView = TrialView()
        // 大きさは、MCR（MrCodeReview）と同じ: 1180 × 780、最小 760 × 520、中央
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1180, height: 780),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentMinSize = NSSize(width: 760, height: 520)
        window.center()
        window.setFrameAutosaveName("MrTrialMainWindow.v2")
        window.contentView = NSHostingView(rootView: contentView)
        window.title = "MrTrial"
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    @objc private func openAPIKey() {
        NotificationCenter.default.post(name: .openAPIKey, object: nil)
    }

    private func setupMainMenu() {
        let mainMenu = NSMenu()

        let appMenuItem = NSMenuItem()
        mainMenu.addItem(appMenuItem)
        let appMenu = NSMenu()
        appMenuItem.submenu = appMenu
        appMenu.addItem(withTitle: tr("MrTrial について", "About MrTrial"), action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        appMenu.addItem(NSMenuItem.separator())
        let keyItem = appMenu.addItem(withTitle: tr("API キー…", "API Key…"), action: #selector(openAPIKey), keyEquivalent: ",")
        keyItem.target = self
        appMenu.addItem(NSMenuItem.separator())
        appMenu.addItem(withTitle: tr("MrTrial を終了", "Quit MrTrial"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")

        let windowMenuItem = NSMenuItem()
        mainMenu.addItem(windowMenuItem)
        let windowMenu = NSMenu(title: tr("ウインドウ", "Window"))
        windowMenuItem.submenu = windowMenu
        windowMenu.addItem(withTitle: tr("閉じる", "Close"), action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        windowMenu.addItem(withTitle: tr("しまう", "Minimize"), action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        NSApp.windowsMenu = windowMenu

        let editMenuItem = NSMenuItem()
        mainMenu.addItem(editMenuItem)
        let editMenu = NSMenu(title: tr("編集", "Edit"))
        editMenuItem.submenu = editMenu
        editMenu.addItem(withTitle: tr("取り消す", "Undo"), action: Selector(("undo:")), keyEquivalent: "z")
        editMenu.addItem(withTitle: tr("やり直す", "Redo"), action: Selector(("redo:")), keyEquivalent: "Z")
        editMenu.addItem(NSMenuItem.separator())
        editMenu.addItem(withTitle: tr("カット", "Cut"), action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: tr("コピー", "Copy"), action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: tr("ペースト", "Paste"), action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: tr("すべてを選択", "Select All"), action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")

        NSApp.mainMenu = mainMenu
    }
}

@main
enum MrTrialMain {
    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.run()
    }
}
