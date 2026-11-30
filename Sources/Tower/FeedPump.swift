import Foundation

/// Runs the dashboard's build-and-push passes while the panel is open.
///
/// A model change never cancels a pass: it marks the feed dirty, and one more pass runs after
/// the current one, `debounce` seconds later. Only `stop()` (the panel hid) cancels.
///
/// 2026-11-26: the controller used to cancel the build in flight on every model change and
/// restart a one second debounce. An open starts a refresh that changes the model for about
/// 15 s while one build takes 5 to 8 s, so a short open never pushed a feed and the Week dial
/// kept the one from the evening before ("CAN'T TELL, last read 13h 42m ago").
@MainActor
final class FeedPump {
    /// One pass: build the feed and push it into the page. It should skip the push when its
    /// task is cancelled, which only `stop()` does.
    typealias Pass = @MainActor () async -> Void

    private let debounce: TimeInterval
    private let pass: Pass
    private var task: Task<Void, Never>?
    private var dirty = false
    /// Bumped by `stop()`, so a stopped loop that is still finishing never clears a newer one.
    private var generation = 0

    init(debounce: TimeInterval, pass: @escaping Pass) {
        self.debounce = debounce
        self.pass = pass
    }

    /// The model changed: one more pass after the current one, or one after `debounce`.
    func changed() { request(after: debounce) }

    /// The panel opened: a pass now, or one more right after the pass already running.
    func startNow() { request(after: 0) }

    /// The panel hid: the pass in flight does not push and nothing runs again.
    func stop() {
        generation += 1
        task?.cancel()
        task = nil
        dirty = false
    }

    private func request(after seconds: TimeInterval) {
        dirty = true
        guard task == nil else { return }
        let mine = generation
        task = Task { [weak self] in
            if seconds > 0 { try? await Task.sleep(nanoseconds: UInt64(seconds * 1e9)) }
            while let self, !Task.isCancelled, self.dirty {
                self.dirty = false
                await self.pass()
                guard !Task.isCancelled, self.dirty else { break }
                try? await Task.sleep(nanoseconds: UInt64(self.debounce * 1e9))
            }
            if let self, self.generation == mine { self.task = nil }
        }
    }
}
