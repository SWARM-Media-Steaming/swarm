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
        let data = Data("WEBVTT\r\n\r\nNOTE test\r\n\r\n1\r\n00:01.250 --> 00:03.000 align:center\r\n<i>Hello</i>\r\n".utf8)
        let cues = Cue.parse(data)
        XCTAssertEqual(cues.first?.text, "Hello")
        XCTAssertEqual(cues.first?.start, 1.25)
        XCTAssertEqual(cues.first?.end, 3)
    }
}
