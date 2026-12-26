// Stands in for the SwarmKit framework, so the test needs no Kotlin build: the part of
// clients/mobile/shared/src/iosMain/.../IosPairing.kt that Bonjour.swift uses.
import Foundation
open class IosDiscovery: NSObject {
    open func denied() {}
    open func found(name: String, host: String, peer: Int32, pair: Int32, fingerprint: String) {}
    open func lost(fingerprint: String) {}
}
