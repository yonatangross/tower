import Foundation
import XCTest
@testable import Tower

/// 2026-11-26: the Week dial read "CAN'T TELL, last read 13h 42m ago" while the store was 30 s
/// old. Every model change cancelled the feed build in flight and threw its result away, and an
/// open starts a refresh that changes the model for about 15 s while one build takes 5 to 8 s.
/// So a short open never pushed a feed, and the page kept the one from the evening before.
@MainActor
final class FeedPumpTests: XCTestCase {
    /// The controller's own pass shape: build, then push unless the pump was stopped.
    private final class Recorder {
        var pushes = 0
        var builds = 0
    }

    private func pump(_ r: Recorder, build: Double, debounce: Double) -> FeedPump {
        FeedPump(debounce: debounce) {
            r.builds += 1
            try? await Task.sleep(nanoseconds: UInt64(build * 1e9))
            guard !Task.isCancelled else { return }
            r.pushes += 1
        }
    }

    /// The model keeps changing faster than one build: a feed still reaches the page, and
    /// more than once, so the page never sits on a picture older than a few builds.
    func testAFeedReachesThePageWhileTheModelKeepsChanging() async {
        let r = Recorder()
        let p = pump(r, build: 0.3, debounce: 0.1)
        p.startNow()
        let end = Date().addingTimeInterval(1.6)
        while Date() < end {
            p.changed()
            try? await Task.sleep(nanoseconds: 50_000_000)
        }
        XCTAssertGreaterThan(r.pushes, 1, "pushes \(r.pushes) of \(r.builds) builds while the model churned")
        p.stop()
    }

    /// Churn does not stack builds: one runs at a time and changes during it fold into one rerun.
    func testChangesDuringABuildFoldIntoOneRerun() async {
        let r = Recorder()
        let p = pump(r, build: 0.3, debounce: 0.05)
        p.startNow()
        try? await Task.sleep(nanoseconds: 100_000_000)
        for _ in 0..<20 { p.changed() }
        try? await Task.sleep(nanoseconds: 1_200_000_000)
        XCTAssertEqual(r.builds, 2, "builds \(r.builds): twenty changes during one build must fold into one rerun")
        XCTAssertEqual(r.pushes, 2)
        p.stop()
    }

    /// A hidden panel stops: the build in flight does not push and nothing reruns.
    func testStopDropsTheBuildInFlightAndAnyRerun() async {
        let r = Recorder()
        let p = pump(r, build: 0.3, debounce: 0.05)
        p.startNow()
        try? await Task.sleep(nanoseconds: 100_000_000)
        p.changed()
        p.stop()
        try? await Task.sleep(nanoseconds: 700_000_000)
        XCTAssertEqual(r.pushes, 0)
        XCTAssertEqual(r.builds, 1)
    }

    /// An open after a stop builds again at once, even while the stopped build is still running.
    func testStartAfterStopBuildsAgain() async {
        let r = Recorder()
        let p = pump(r, build: 0.3, debounce: 0.05)
        p.startNow()
        try? await Task.sleep(nanoseconds: 50_000_000)
        p.stop()
        p.startNow()
        try? await Task.sleep(nanoseconds: 600_000_000)
        XCTAssertEqual(r.pushes, 1)
        p.stop()
    }
}
