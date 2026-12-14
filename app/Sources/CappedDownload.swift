import Foundation

/// 上限つきの取得。受け取りは画面とは別の列で、まとまった単位。上限を超えた時点でやめる
final class CappedDownload: NSObject, URLSessionDataDelegate {
    private let maxBytes: Int
    // 以下は、delegate の列（直列）だけが触る
    private var data = Data()
    private var accepted = false
    private var finish: ((Data?) -> Void)?

    private init(maxBytes: Int) { self.maxBytes = maxBytes }

    /// 200 で、https のままで、上限以内のときだけ中身を返す。Cookie などは残さない
    static func get(_ url: URL, maxBytes: Int, configuration: URLSessionConfiguration = .ephemeral) async -> Data? {
        let loader = CappedDownload(maxBytes: maxBytes)
        let session = URLSession(configuration: configuration, delegate: loader, delegateQueue: nil)
        let task = session.dataTask(with: url)
        return await withTaskCancellationHandler {
            await withCheckedContinuation { done in
                loader.finish = { done.resume(returning: $0) }
                task.resume()
                session.finishTasksAndInvalidate()
            }
        } onCancel: {
            task.cancel()
        }
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
                    completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        accepted = (response as? HTTPURLResponse)?.statusCode == 200 && response.url?.scheme == "https"
            && response.expectedContentLength <= Int64(maxBytes)
        completionHandler(accepted ? .allow : .cancel)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive chunk: Data) {
        guard accepted else { return }
        data.append(chunk)
        if data.count > maxBytes {
            accepted = false
            data = Data()
            dataTask.cancel()
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        finish?(error == nil && accepted ? data : nil)
        finish = nil
    }
}
