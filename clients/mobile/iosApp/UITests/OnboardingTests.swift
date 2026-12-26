import XCTest

final class OnboardingTests: XCTestCase {
    private func element(_ app: XCUIApplication, _ text: String) -> XCUIElement {
        let match = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
        XCTAssertTrue(match.waitForExistence(timeout: 25))
        return match
    }

    func testApprovalCode() {
        let app = XCUIApplication()
        app.launchArguments = ["--fake-approval"]
        app.launch()
        element(app, "Get a code").tap()
        _ = element(app, "1 2 3 4 5 6 7 8")
    }

    func testPinnedLibraryAndVideo() {
        let app = XCUIApplication()
        app.launchArguments = ["--test-peer"]
        app.launch()
        element(app, "Test server").tap()
        element(app, "Test Pattern").tap()
        element(app, "Play").tap()
        // The actual player clock has advanced, not just the loading screen.
        _ = element(app, "0:01")
    }
}
