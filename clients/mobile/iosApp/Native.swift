import Foundation
import Security
import SwarmKit
import SwarmMobile
import UIKit

enum StartupError: Error { case unavailable }

struct Vault {
    let service: String

    private func query(_ name: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: service,
         kSecAttrAccount as String: name,
         kSecAttrSynchronizable as String: false]
    }

    func read(_ name: String) throws -> String? {
        var request = query(name)
        request[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let value = result as? Data,
              let text = String(data: value, encoding: .utf8) else { throw StartupError.unavailable }
        return text
    }

    func write(_ name: String, _ value: String?) throws {
        let key = query(name)
        guard let value else {
            let status = SecItemDelete(key as CFDictionary)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw StartupError.unavailable }
            return
        }
        let attributes: [String: Any] = [
            kSecValueData as String: Data(value.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        ]
        let update = SecItemUpdate(key as CFDictionary, attributes as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound,
              SecItemAdd(key.merging(attributes) { _, new in new } as CFDictionary, nil) == errSecSuccess
        else { throw StartupError.unavailable }
    }
}

private final class Operation: NSObject, IosCancellation {
    let stop: () -> Void
    init(_ stop: @escaping () -> Void) { self.stop = stop }
    func cancel() { stop() }
}

private let failed = #"{"error":{"code":"internal"}}"#

// Rust owns both buffers only for the duration of the callback. Its terminal
// result is the sole owner of the retained context, including after cancel.
private let receive: SwarmCallback = { context, _, json, bytes, count in
    guard let context, let json else { return }
    let text = String(cString: json)
    let callback = Unmanaged<IosReply>.fromOpaque(context)
    if text.hasPrefix("{\"event\":") {
        let reply = callback.takeUnretainedValue()
        DispatchQueue.main.async { reply.event(json: text) }
    } else {
        let reply = callback.takeRetainedValue()
        let body = bytes.map { String(decoding: UnsafeBufferPointer(start: $0, count: count), as: UTF8.self) } ?? ""
        DispatchQueue.main.async { reply.finish(json: text, body: body) }
    }
}

private func take(_ pointer: UnsafeMutablePointer<CChar>?) -> [String: Any]? {
    guard let pointer else { return nil }
    defer { swarm_string_free(pointer) }
    let bytes = Data(bytes: pointer, count: strlen(pointer))
    guard let object = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any] else { return nil }
    return object["result"] as? [String: Any]
}

final class PrivateSession: NSObject, URLSessionTaskDelegate {
    static let shared: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.timeoutIntervalForRequest = 12
        config.timeoutIntervalForResource = 15
        return URLSession(configuration: config, delegate: PrivateSession(), delegateQueue: nil)
    }()

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

class Native: NSObject, IosNative {
    let vault: Vault
    let fingerprint: String
    let service: String?
    private let client: UInt64
    private let bonjour = Bonjour()
    private let defaults: UserDefaults
    weak var root: UIViewController?

    init(vault: Vault, service: String?) throws {
        self.vault = vault
        defaults = UserDefaults(suiteName: vault.service) ?? .standard
        if let service, let url = URLComponents(string: service), url.scheme == "https",
           url.host != nil, url.user == nil, url.password == nil, url.query == nil, url.fragment == nil {
            self.service = service
        } else {
            self.service = nil
        }
        let identity: String
        // Removing the app deletes its settings, Kid Mode among them, but not the
        // Keychain. Servers must not trust a new installation because of the old one.
        if let stored = try vault.read("identity"), defaults.bool(forKey: "installed") {
            identity = stored
        } else {
            guard let value = take(swarm_identity_create()) else { throw StartupError.unavailable }
            identity = String(decoding: try JSONSerialization.data(withJSONObject: value), as: UTF8.self)
            try vault.write("access", nil)
            try vault.write("identity", identity)
            defaults.set(true, forKey: "installed")
        }
        guard let object = try JSONSerialization.jsonObject(with: Data(identity.utf8)) as? [String: Any],
              let pin = object["fingerprint"] as? String,
              let handle = take(swarm_start(identity))?["client"] as? NSNumber else { throw StartupError.unavailable }
        fingerprint = pin
        client = handle.uint64Value
    }

    deinit { swarm_stop(client) }

    func request(operation: String, argument: String, json: String, reply: IosReply) -> IosCancellation {
        let context = Unmanaged.passRetained(reply).toOpaque()
        let number: UInt64
        switch operation {
        case "signal": number = swarm_open_signaling(client, json, receive, context)
        case "connect": number = swarm_connect(client, json, receive, context)
        case "request": number = swarm_request(client, argument, json, receive, context)
        case "pair": number = swarm_pair(client, argument, json, receive, context)
        case "check": number = swarm_check_network(client, json, receive, context)
        case "changed": number = swarm_network_changed(client, receive, context)
        default: number = 0
        }
        if number == 0 {
            Unmanaged<IosReply>.fromOpaque(context).release()
            reply.finish(json: failed, body: "")
        }
        return Operation { [client] in swarm_cancel(client, number) }
    }

    func proxy(server: String, path: String) -> String? {
        take(swarm_proxy_url(client, server, path))?["url"] as? String
    }

    func disconnect(server: String) { swarm_disconnect(client, server) }

    func rest(method: String, path: String, token: String?, body: String?, reply: IosReply) -> IosCancellation {
        guard let service, let url = URL(string: service + path) else {
            reply.finish(json: failed, body: "")
            return Operation {}
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if let token {
            guard token.utf8.allSatisfy({ $0 >= 33 && $0 < 127 }) else {
                reply.finish(json: failed, body: "")
                return Operation {}
            }
            request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        }
        if let body {
            request.httpBody = Data(body.utf8)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let task = PrivateSession.shared.dataTask(with: request) { data, response, _ in
            let status = (response as? HTTPURLResponse)?.statusCode ?? 0
            let text = data.flatMap { String(data: $0, encoding: .utf8) } ?? ""
            DispatchQueue.main.async {
                reply.finish(json: status == 0 ? failed : "{\"result\":{\"status\":\(status)}}", body: text)
            }
        }
        task.resume()
        return Operation { task.cancel() }
    }

    func token() -> String? { try? vault.read("access") }

    func saveToken(value: String?) -> Bool {
        do {
            try vault.write("access", value)
            return true
        } catch { return false }
    }

    private func catalog(_ key: String) -> URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent(key)
    }

    func read(key: String) -> String? {
        if key.hasPrefix("catalog-") { return try? String(contentsOf: catalog(key), encoding: .utf8) }
        return defaults.string(forKey: key)
    }

    func write(key: String, value: String?) {
        if key.hasPrefix("catalog-") {
            if let value {
                try? Data(value.utf8).write(to: catalog(key), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            } else {
                try? FileManager.default.removeItem(at: catalog(key))
            }
        } else {
            defaults.set(value, forKey: key)
        }
    }

    func browse(discovery: IosDiscovery?) { bonjour.browse(discovery) }

    func licenses() {
        guard let url = Bundle.main.url(forResource: "ThirdPartyLicenses", withExtension: "txt"),
              let text = try? String(contentsOf: url, encoding: .utf8) else { return }
        let page = UIViewController()
        let content = UITextView()
        content.isEditable = false
        content.font = .preferredFont(forTextStyle: .body)
        content.adjustsFontForContentSizeCategory = true
        content.text = text
        page.view = content
        page.title = "Third-party licences"
        page.navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak page] _ in
            page?.dismiss(animated: true)
        })
        root?.present(UINavigationController(rootViewController: page), animated: true)
    }
}
