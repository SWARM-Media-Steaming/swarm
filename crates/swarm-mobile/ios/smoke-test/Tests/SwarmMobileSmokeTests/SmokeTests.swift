import SwarmMobileSmoke
import XCTest

final class SmokeTests: XCTestCase {
    func testTheLibraryRunsOnIOS() throws {
        XCTAssertEqual(try Smoke.run(), #"{"result":{"proxy":"ok","servers":[]}}"#)
    }
}
