import XCTest

final class OnboardingTests: XCTestCase {
    private func element(_ app: XCUIApplication, _ text: String, _ kind: XCUIElement.ElementType = .any) -> XCUIElement {
        let match = app.descendants(matching: kind).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
        XCTAssertTrue(match.waitForExistence(timeout: 25))
        return match
    }

    func testApprovalCode() {
        let app = XCUIApplication()
        app.launchArguments = ["--fake-approval"]
        app.launch()
        // A sentence above the button says the same.
        element(app, "Get a code", .button).tap()
        _ = element(app, "1 2 3 4 5 6 7 8")
    }

    func testPinnedLibraryAndVideo() {
        let app = XCUIApplication()
        app.launchArguments = ["--test-peer"]
        app.launch()
        element(app, "Test server").tap()
        element(app, "Test Pattern").tap()
        element(app, "Play").tap()
        // The actual player clock has advanced, not just the loading screen. It
        // shows any one second only briefly, and the controls hide themselves,
        // so take any time short of the video's length and ask again. The length
        // is on screen while loading too, so it must be the 0:30 left out here:
        // any other would pass for elapsed time.
        let clock = app.staticTexts.matching(NSPredicate(format: "label MATCHES %@", "0:(0[1-9]|[12][0-9])")).firstMatch
        let deadline = Date().addingTimeInterval(20)
        var advanced = false
        while !advanced && Date() < deadline {
            advanced = clock.waitForExistence(timeout: 1) && app.staticTexts["0:30"].exists
            if !advanced && !app.buttons["Back"].exists {
                app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)).tap()
            }
        }
        XCTAssertTrue(advanced)
    }
}
