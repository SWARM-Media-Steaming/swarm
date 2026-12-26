import Foundation
import Network
import SwarmKit

// Network.framework is used only for Bonjour and path notifications. The
// pairing socket and the QUIC transport both belong to SwarmMobile.
final class Bonjour: NSObject, NetServiceDelegate {
    private var browser: NWBrowser?
    private var discovery: IosDiscovery?
    private var services = [NWEndpoint: NetService]()
    private var pins = [NetService: String]()

    func browse(_ target: IosDiscovery?) {
        browser?.cancel()
        browser = nil
        services.values.forEach { $0.stop() }
        services.removeAll()
        pins.removeAll()
        discovery = target
        guard target != nil else { return }
        let next = NWBrowser(for: .bonjour(type: "_swarm-peer._udp", domain: "local."), using: .udp)
        browser = next
        next.stateUpdateHandler = { [weak self, weak next] state in
            guard let self, self.browser === next else { return }
            // kDNSServiceErr_PolicyDenied
            switch state {
            case .waiting(.dns(-65570)), .failed(.dns(-65570)): self.discovery?.denied()
            default: break
            }
        }
        next.browseResultsChangedHandler = { [weak self, weak next] results, _ in
            guard let self, self.browser === next else { return }
            self.update(Set(results.map(\.endpoint)))
        }
        next.start(queue: .main)
    }

    private func update(_ endpoints: Set<NWEndpoint>) {
        for endpoint in services.keys.filter({ !endpoints.contains($0) }) {
            guard let service = services.removeValue(forKey: endpoint) else { continue }
            service.stop()
            if let pin = pins.removeValue(forKey: service), !pins.values.contains(pin) {
                discovery?.lost(fingerprint: pin)
            }
        }
        for endpoint in endpoints where services[endpoint] == nil {
            guard case let .service(name, type, domain, _) = endpoint else { continue }
            let service = NetService(domain: domain, type: type, name: name)
            services[endpoint] = service
            service.delegate = self
            service.resolve(withTimeout: 5)
        }
    }

    func netServiceDidResolveAddress(_ sender: NetService) {
        guard services.values.contains(where: { $0 === sender }),
              let data = sender.txtRecordData() else { return }
        let record = NetService.dictionary(fromTXTRecord: data)
        func text(_ field: String) -> String? {
            record[field].flatMap { String(data: $0, encoding: .utf8) }
        }
        guard let pin = text("fingerprint"), let peer = Int32(text("peer_port") ?? ""),
              let pair = Int32(text("pair_port") ?? "") else { return }
        let addresses = (sender.addresses ?? []).compactMap { data -> String? in
            guard data.count >= MemoryLayout<sockaddr>.size else { return nil }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            let result = data.withUnsafeBytes { raw -> Int32 in
                guard let base = raw.baseAddress else { return -1 }
                return getnameinfo(base.assumingMemoryBound(to: sockaddr.self), socklen_t(data.count),
                                   &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST)
            }
            return result == 0 ? String(cString: host) : nil
        }
        guard let address = addresses.first(where: { !$0.contains(":") }) ?? addresses.first else { return }
        pins[sender] = pin
        discovery?.found(name: text("name") ?? sender.name, host: address, peer: peer, pair: pair, fingerprint: pin)
    }
}
