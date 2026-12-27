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
        // is on screen while loading too, so it must be the 5:00 left out here:
        // any other would pass for elapsed time.
        let clock = app.staticTexts.matching(NSPredicate(format: "label MATCHES %@", "(?!0:00)[0-4]:[0-5][0-9]")).firstMatch
        // A loaded runner can take 20 seconds over one look or tap, so the video
        // outlasts the deadline, and every tap is followed by another look.
        // `exists` rather than waiting: a wait that times out spends ten more
        // seconds describing the screen.
        let deadline = Date().addingTimeInterval(90)
        var advanced = false
        var lastLook = false
        repeat {
            lastLook = Date() >= deadline
            advanced = clock.exists && app.staticTexts["5:00"].exists
            if !advanced && !lastLook && !app.buttons["Back"].exists {
                app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)).tap()
            }
        } while !advanced && !lastLook
        XCTAssertTrue(advanced)
    }
}
