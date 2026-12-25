import Foundation
import SwarmMobile

public enum Smoke {
    struct Failure: Error {
        let answer: String
    }

    /// Creates an identity, starts a client with it, and asks the client to
    /// check itself, which opens a real socket to its own proxy. Returns the
    /// JSON that the callback received.
    public static func run() throws -> String {
        let identity = try result(of: swarm_identity_create())
        let started = try result(of: swarm_start(json(identity))) as? [String: Any]
        guard let client = (started?["client"] as? NSNumber)?.uint64Value else {
            throw Failure(answer: "no client")
        }
        defer { swarm_stop(client) }

        let inbox = Inbox()
        let context = Unmanaged.passRetained(inbox).toOpaque()
        let callback: SwarmCallback = { context, _, json, _, _ in
            guard let context, let json else { return }
            // This operation has one callback, so its context ends here.
            let inbox = Unmanaged<Inbox>.fromOpaque(context).takeRetainedValue()
            inbox.answer = String(cString: json)
            inbox.arrived.signal()
        }
        _ = swarm_network_changed(client, callback, context)
        guard inbox.arrived.wait(timeout: .now() + 30) == .success else {
            throw Failure(answer: "no callback")
        }
        return inbox.answer
    }

    private final class Inbox {
        let arrived = DispatchSemaphore(value: 0)
        var answer = ""
    }

    private static func json(_ value: Any) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: value), as: UTF8.self)
    }

    private static func result(of answer: UnsafeMutablePointer<CChar>?) throws -> Any {
        guard let answer else { throw Failure(answer: "NULL") }
        defer { swarm_string_free(answer) }
        let text = String(cString: answer)
        let envelope = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
        guard let result = envelope?["result"] else { throw Failure(answer: text) }
        return result
    }
}
