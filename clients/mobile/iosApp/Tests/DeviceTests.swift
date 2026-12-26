import XCTest
@testable import SWARM

final class DeviceTests: XCTestCase {
    func testKeychainSurvivesRestartAndReplacesAndRemovesToken() throws {
        let vault = Vault(service: "app.swarm.mobile.test." + UUID().uuidString)
        defer {
            UserDefaults.standard.removePersistentDomain(forName: vault.service)
            try? vault.write("identity", nil)
            try? vault.write("access", nil)
        }
        let first = try Native(vault: vault, service: nil)
        XCTAssertTrue(first.saveToken(value: "first"))
        let second = try Native(vault: vault, service: nil)
        XCTAssertEqual(second.fingerprint, first.fingerprint)
        XCTAssertEqual(second.token(), "first")
        XCTAssertTrue(second.saveToken(value: "second"))
        XCTAssertEqual(first.token(), "second")
        XCTAssertTrue(first.saveToken(value: nil))
        XCTAssertNil(second.token())
    }

    // Removing the app takes its settings, and so Kid Mode, but leaves the Keychain.
    func testAnInstallationAfterRemovingTheAppHasToBeApprovedAgain() throws {
        let vault = Vault(service: "app.swarm.mobile.test." + UUID().uuidString)
        defer {
            UserDefaults.standard.removePersistentDomain(forName: vault.service)
            try? vault.write("identity", nil)
            try? vault.write("access", nil)
        }
        let removed = try Native(vault: vault, service: nil)
        XCTAssertTrue(removed.saveToken(value: "approved"))
        UserDefaults.standard.removePersistentDomain(forName: vault.service)
        let installed = try Native(vault: vault, service: nil)
        XCTAssertNotEqual(installed.fingerprint, removed.fingerprint)
        XCTAssertNil(installed.token())
        XCTAssertEqual(try Native(vault: vault, service: nil).fingerprint, installed.fingerprint)
    }

    func testAnnouncementsAreReadWithoutTrustingThem() {
        let usual = ["fingerprint=ab", "peer_port=8543", "pair_port=8544"]
        let cases: [(String, [String], String?)] = [
            ("an ordinary server", usual, "ab"),
            ("a key without a value beside the usual ones", usual + ["flag"], "ab"),
            ("only a key without a value", ["fingerprint"], nil),
            ("the name has no value", usual + ["name"], "ab"),
            ("a port that does not fit", ["fingerprint=ab", "peer_port=99999999999", "pair_port=1"], nil),
        ]
        for (label, entries, fingerprint) in cases {
            let record = Data(entries.flatMap { [UInt8($0.utf8.count)] + Array($0.utf8) })
            XCTAssertEqual(Announcement(record)?.fingerprint, fingerprint, label)
        }
        XCTAssertNil(Announcement(Data([200, 65])), "cut short")
        XCTAssertNil(Announcement(Data("\u{e}fingerprint=".utf8 + [0xff, 0xfe])), "not text")
    }

    func testWebVTTKeepsOnlyTimedCues() {
        let cases = [
            "ordinary text": String(repeating: "word ", count: 40_000),
            "unfinished tags": String(repeating: "<", count: 200_000),
            "unfinished named tags": String(repeating: "<i", count: 100_000),
        ]
        for (label, text) in cases {
            let file = """
            WEBVTT

            NOTE test

            1
            00:01.250 --> 00:03.000 align:center
            <i>Hello</i> &lt;there&gt; &amp; friends

            00:03.000 --> 00:04.000
            \(text)
            """
            let data = Data(file.replacingOccurrences(of: "\n", with: "\r\n").utf8)
            let start = ContinuousClock.now
            let cues = Cue.parse(data)
            XCTAssertLessThan(ContinuousClock.now - start, .seconds(20), label)
            XCTAssertEqual(cues.count, 2, label)
            XCTAssertEqual(cues.first?.text, "Hello <there> & friends", label)
            XCTAssertEqual(cues.first?.start, 1.25, label)
            XCTAssertEqual(cues.first?.end, 3, label)
            XCTAssertTrue(cues.last?.text == text, label)
        }
    }
}
