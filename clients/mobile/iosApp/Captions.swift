import UIKit

struct Cue {
    let start: Double
    let end: Double
    let text: String

    static func parse(_ data: Data) -> [Cue] {
        guard data.count <= 8_388_608, let source = String(data: data, encoding: .utf8) else { return [] }
        let lines = source.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
        func time(_ value: String) -> Double? {
            let fields = value.split(separator: ":")
            guard (2...3).contains(fields.count), let seconds = Double(fields.last ?? ""),
                  let minutes = Double(fields[fields.count - 2]), let hours = fields.count == 3 ? Double(fields[0]) : 0
            else { return nil }
            return hours * 3600 + minutes * 60 + seconds
        }
        return lines.components(separatedBy: "\n\n").compactMap { block in
            let rows = block.components(separatedBy: "\n")
            guard let index = rows.firstIndex(where: { $0.contains("-->") }) else { return nil }
            let fields = rows[index].components(separatedBy: "-->")
            guard fields.count == 2, let start = time(fields[0].trimmingCharacters(in: .whitespaces)),
                  let end = time(String(fields[1].split(whereSeparator: \.isWhitespace).first ?? "")),
                  start.isFinite, end.isFinite, end > start else { return nil }
            let text = rows.dropFirst(index + 1).joined(separator: "\n")
                .replacingOccurrences(of: "<[^>]*>", with: "", options: .regularExpression)
                .replacingOccurrences(of: "&lt;", with: "<")
                .replacingOccurrences(of: "&gt;", with: ">")
                .replacingOccurrences(of: "&amp;", with: "&")
            return Cue(start: start, end: end, text: text)
        }
    }
}
