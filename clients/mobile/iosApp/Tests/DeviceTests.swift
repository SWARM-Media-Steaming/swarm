import XCTest
@testable import SWARM

final class DeviceTests: XCTestCase {
    func testKeychainSurvivesRestartAndReplacesAndRemovesToken() throws {
        let vault = Vault(service: "app.swarm.mobile.test." + UUID().uuidString)
        defer {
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

    func testWebVTTKeepsOnlyTimedCues() {
        let data = Data("WEBVTT\r\n\r\nNOTE test\r\n\r\n1\r\n00:01.250 --> 00:03.000 align:center\r\n<i>Hello</i>\r\n".utf8)
        let cues = Cue.parse(data)
        XCTAssertEqual(cues.first?.text, "Hello")
        XCTAssertEqual(cues.first?.start, 1.25)
        XCTAssertEqual(cues.first?.end, 3)
    }
}
