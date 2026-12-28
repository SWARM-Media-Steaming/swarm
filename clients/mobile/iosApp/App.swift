import UIKit
import Network
import SwarmKit

@main
final class App: UIResponder, UIApplicationDelegate {
    private let monitor = NWPathMonitor()
    private var controller: IosApp?
    private var page: UIViewController?

    /// iOS can drop the scene while music plays and connect another one later,
    /// so the app and its page belong to the process.
    fileprivate func open() -> UIViewController {
        if let page { return page }
        do {
            let bundle = Bundle.main
            let service = bundle.object(forInfoDictionaryKey: "SwarmService") as? String
            let vault = Vault(service: "app.swarm.mobile")
            let native: Native
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("--test-peer") {
                native = try TestPeer(vault: Vault(service: "app.swarm.mobile.peer-test"), service: nil)
            } else if ProcessInfo.processInfo.arguments.contains("--fake-approval") {
                native = try FakeApproval(vault: Vault(service: "app.swarm.mobile.ui-test"), service: "https://example.invalid")
            } else {
                native = try Native(vault: vault, service: service)
            }
            #else
            native = try Native(vault: vault, service: service)
            #endif
            let version = bundle.object(forInfoDictionaryKey: "SwarmVersion") as? String ?? "0.1.0-dev"
            let app = IosApp(native: native, video: Player(video: true), music: Player(video: false),
                             name: UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone",
                             fingerprint: native.fingerprint, version: version, serviceUrl: native.service)
            controller = app
            let view = app.controller()
            page = view
            native.root = view
            let swipe = UIScreenEdgePanGestureRecognizer(target: self, action: #selector(back(_:)))
            swipe.edges = .left
            view.view.addGestureRecognizer(swipe)
            monitor.pathUpdateHandler = { [weak self] path in
                self?.controller?.networkChanged(online: path.status == .satisfied, mobile: path.usesInterfaceType(.cellular))
            }
            monitor.start(queue: .main)
            return view
        } catch {
            let page = UIViewController()
            let label = UILabel()
            label.text = "SWARM couldn't open its saved connection. Unlock your device and restart SWARM."
            label.numberOfLines = 0
            label.textAlignment = .center
            page.view = label
            return page
        }
    }

    @objc private func back(_ swipe: UIScreenEdgePanGestureRecognizer) {
        if swipe.state == .ended && swipe.translation(in: swipe.view).x > 40 { controller?.back() }
    }

    fileprivate func foreground() { controller?.foreground() }
    fileprivate func background() { controller?.background() }
    func applicationWillTerminate(_ application: UIApplication) { controller?.close() }
}

final class Scene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private var app: App? { UIApplication.shared.delegate as? App }

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.overrideUserInterfaceStyle = .dark
        window.rootViewController = app?.open()
        window.makeKeyAndVisible()
        self.window = window
    }

    func sceneDidDisconnect(_ scene: UIScene) {
        window?.rootViewController = nil
        window = nil
    }

    // Also sent when the app starts.
    func sceneWillEnterForeground(_ scene: UIScene) { app?.foreground() }
    func sceneDidEnterBackground(_ scene: UIScene) { app?.background() }
}

#if DEBUG
// The test server learns the new installation's public pin once. Only discovery
// and its owner's approval are supplied here. Catalog, negotiation and playback
// use Rust.
private final class TestPeer: Native {
    private var peer: (Int32, String)?
    private var fetching = false
    private var target: IosDiscovery?

    override func request(operation: String, argument: String, json: String, reply: IosReply) -> IosCancellation {
        guard operation == "pair" else {
            return super.request(operation: operation, argument: argument, json: json, reply: reply)
        }
        reply.finish(json: #"{"result":{"ok":true,"code":"12345678","activation_id":"test","poll_token":"test","status":"approved"}}"#, body: "")
        return FakeOperation()
    }

    override func browse(discovery: IosDiscovery?) {
        target = discovery
        guard let discovery else { return }
        if let peer {
            discovery.found(name: "Test server", host: "127.0.0.1", peer: peer.0, pair: peer.0, fingerprint: peer.1)
            return
        }
        guard !fetching, let url = URL(string: "http://127.0.0.1:48173/" + fingerprint) else { return }
        fetching = true
        PrivateSession.shared.dataTask(with: url) { [weak self] data, _, _ in
            guard let data, let info = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  let port = info["port"] as? NSNumber, let pin = info["fingerprint"] as? String else { return }
            DispatchQueue.main.async {
                guard let self else { return }
                self.peer = (port.int32Value, pin)
                self.browse(discovery: self.target)
            }
        }.resume()
    }
}

// Simulator UI tests use the real Compose onboarding and an offline service.
private final class FakeApproval: Native {
    override func rest(method: String, path: String, token: String?, body: String?, reply: IosReply) -> IosCancellation {
        let answer = path == "/api/v1/activations"
            ? #"{"activation_id":"test","code":"12345678","access_token":"test","poll_token":"test","expires_at":"later"}"#
            : #"{"available":false,"status":"pending","expires_at":"later"}"#
        reply.finish(json: #"{"result":{"status":200}}"#, body: answer)
        return FakeOperation()
    }

    override func browse(discovery: IosDiscovery?) {}
}

private final class FakeOperation: NSObject, IosCancellation {
    func cancel() {}
}
#endif
