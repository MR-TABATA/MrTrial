import Foundation

// MARK: - Core Runner Helper

class CoreRunner {
    static let shared = CoreRunner()
    private let keys: APIKeyStore
    private let binary: (() -> String?)?

    /// 試験では、キーの置き場と core の場所を差し替える
    init(keys: APIKeyStore = KeychainAPIKeyStore(), binary: (() -> String?)? = nil) {
        self.keys = keys
        self.binary = binary
    }
    private let outputQueue = DispatchQueue(label: "com.mrtrial.runner.output")

    /// core（`mrtrial`）の場所。注意: macOS は大文字と小文字を区別しないので、本体 `MrTrial` の隣で
    /// `mrtrial` を探すと、本体自身に当たる。本体と同じフォルダは、探さない。
    static func locateCore(env: [String: String], executable: String?,
                           exists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) }) -> String? {
        var candidates: [String] = []
        if let forced = env["MRTRIAL_CORE_PATH"] { candidates.append(forced) }
        if let exec = executable {
            var dir = URL(fileURLWithPath: exec).deletingLastPathComponent()
            // .app の中: Contents/MacOS/MrTrial → Contents/Helpers/mrtrial
            candidates.append(dir.deletingLastPathComponent().appendingPathComponent("Helpers/mrtrial").path)
            // ソースからのビルド: 親をたどって、Rust の出力先
            for _ in 0..<6 {
                candidates.append(dir.appendingPathComponent("target/release/mrtrial").path)
                candidates.append(dir.appendingPathComponent("target/debug/mrtrial").path)
                dir = dir.deletingLastPathComponent()
            }
        }
        // 決まった置き場（カレントディレクトリは探さない）
        let home = env["HOME"] ?? ""
        candidates += ["\(home)/.local/bin/mrtrial", "/opt/homebrew/bin/mrtrial", "/usr/local/bin/mrtrial"]
        let itself = executable?.lowercased()
        return candidates.first { $0.lowercased() != itself && exists($0) }
    }

    private func findBinary() -> String? {
        if let b = binary { return b() }
        return Self.locateCore(env: ProcessInfo.processInfo.environment, executable: Bundle.main.executablePath)
    }

    /// LLM を呼ぶ指示（`eval`・`translate` の `--yes`）だけに、API キーを渡す
    static func needsAPIKey(args: [String]) -> Bool {
        args.contains("--yes") && (args.contains("eval") || args.contains("translate"))
    }

    /// 親の環境のキーは引き継がない（画面で削除したら、使われないように）。登録したキーだけを、必要な指示に渡す
    static func coreEnvironment(_ parent: [String: String], args: [String], keys: APIKeyStore) throws -> [String: String] {
        var env = parent
        env.removeValue(forKey: "ANTHROPIC_API_KEY")
        if needsAPIKey(args: args), let key = try keys.read() { env["ANTHROPIC_API_KEY"] = key }
        return env
    }

    private func setupProcessEnvironment(_ process: Process, args: [String]) throws {
        var env = try Self.coreEnvironment(ProcessInfo.processInfo.environment, args: args, keys: keys)
        let currentPath = env["PATH"] ?? ""
        let home = env["HOME"] ?? ""
        let localBin = "\(home)/.local/bin"
        env["PATH"] = "\(localBin):/opt/homebrew/bin:/usr/local/bin:\(currentPath)"
        env["MRTRIAL_LANG"] = AppText.code   // core の文章も、窓と同じ言語にする
        process.environment = env

        // 作業フォルダはホーム（起動した場所の設定ファイルなどを、拾わないように）
        if !home.isEmpty { process.currentDirectoryURL = URL(fileURLWithPath: home) }
    }

    func run(args: [String], completion: @escaping (Bool, String) -> Void) {
        _ = runCancellable(args: args, completion: completion)
    }

    /// 返す関数は、実行中の core に SIGINT を送る（core は、呼んでいる claude を止めて終わる）
    func runCancellable(args: [String], completion: @escaping (Bool, String) -> Void) -> () -> Void {
        guard let binaryPath = findBinary() else {
            completion(false, tr("コア実行器 'mrtrial' が見つかりません。先に 'cargo build' を実行してください。", "The core command 'mrtrial' was not found. Run 'cargo build' first."))
            return {}
        }

        let process = Process()
        process.executableURL = URL(fileURLWithPath: binaryPath)
        process.arguments = args
        do {
            try setupProcessEnvironment(process, args: args)
        } catch {
            // キーを読めなければ、core を起動しない。呼び元が中断の口を受け取ったあとに、知らせる
            DispatchQueue.main.async { completion(false, error.localizedDescription) }
            return {}
        }

        DispatchQueue.global(qos: .userInitiated).async {
            let pipe = Pipe()
            process.standardOutput = pipe
            process.standardError = pipe

            var accumulatedData = Data()
            let handle = pipe.fileHandleForReading

            handle.readabilityHandler = { h in
                let data = h.availableData
                guard !data.isEmpty else { return }
                self.outputQueue.async {
                    accumulatedData.append(data)
                }
            }

            process.terminationHandler = { proc in
                handle.readabilityHandler = nil
                self.outputQueue.async {
                    let remaining = handle.readDataToEndOfFile()
                    accumulatedData.append(remaining)
                    let text = String(decoding: accumulatedData, as: UTF8.self)
                    DispatchQueue.main.async {
                        completion(proc.terminationStatus == 0, text.trimmingCharacters(in: .whitespacesAndNewlines))
                    }
                }
            }

            do {
                try process.run()
            } catch {
                DispatchQueue.main.async {
                    completion(false, tr("実行エラー: \(error.localizedDescription)", "Couldn't run: \(error.localizedDescription)"))
                }
            }
        }
        return { if process.isRunning { process.interrupt() } }
    }
}
