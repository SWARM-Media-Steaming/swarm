// Runs the app's Bonjour.swift beside two advertisements and prints the pins it
// reports. Arguments: the hostile TXT record in hex, or "none", then the pin of
// an ordinary server. Both are registered on this machine only, never on a network.
import dnssd
import Foundation
import SwarmKit

final class Heard: IosDiscovery {
    override func denied() { say("denied") }
    override func found(name: String, host: String, peer: Int32, pair: Int32, fingerprint: String) { say("found " + fingerprint) }
}

func say(_ line: String) { FileHandle.standardOutput.write(Data((line + "\n").utf8)) }

var registered = [DNSServiceRef?]()
func advertise(_ name: String, _ record: [UInt8]) {
    var service: DNSServiceRef?
    let thisMachineOnly = UInt32.max // kDNSServiceInterfaceIndexLocalOnly
    let error = record.withUnsafeBytes {
        DNSServiceRegister(&service, 0, thisMachineOnly, name, "_swarm-peer._udp", "local.", nil,
                           UInt16(9).bigEndian, UInt16(record.count), $0.baseAddress, nil, nil)
    }
    if error != 0 { say("not advertised \(error)") }
    registered.append(service)
}

func entry(_ text: String) -> [UInt8] { [UInt8(text.utf8.count)] + Array(text.utf8) }

let hostile = CommandLine.arguments[1], pin = CommandLine.arguments[2]
if hostile != "none" {
    let digits = Array(hostile)
    advertise("Hostile " + pin.prefix(8), stride(from: 0, to: digits.count, by: 2).map { UInt8(String(digits[$0...$0 + 1]), radix: 16)! })
}
advertise("Home " + pin.prefix(8), ["fingerprint=" + pin, "peer_port=9", "pair_port=9", "name=Home"].flatMap(entry))

let heard = Heard()
let bonjour = Bonjour()
bonjour.browse(heard)
// Long enough to have resolved both.
DispatchQueue.main.asyncAfter(deadline: .now() + 8) { say("still running"); exit(0) }
RunLoop.main.run()
