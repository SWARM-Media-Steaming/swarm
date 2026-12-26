import Foundation

struct Cue {
    let start: Double
    let end: Double
    let text: String

    /// The text on screen at this moment. It is cut short because the label is
    /// laid out on the main thread, where a long run of emoji takes time that
    /// grows with the cube of its length. Counted in scalars, as one visible
    /// character can be made of any number of them.
    static func shown(_ cues: [Cue], at position: Double) -> String {
        let limit = 500
        var text = String.UnicodeScalarView()
        for cue in cues where cue.start <= position && position < cue.end {
            if !text.isEmpty { text.append("\n") }
            text.append(contentsOf: cue.text.unicodeScalars.prefix(max(0, limit - text.count)))
            if text.count >= limit { break }
        }
        return String(text)
    }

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
        var cues = [Cue]()
        for block in lines.components(separatedBy: "\n\n") {
            if Task.isCancelled { return [] }
            let rows = block.split(separator: "\n")
            guard let index = rows.firstIndex(where: { $0.contains("-->") }) else { continue }
            let fields = rows[index].components(separatedBy: "-->")
            guard fields.count == 2, let start = time(fields[0].trimmingCharacters(in: .whitespaces)),
                  let end = time(String(fields[1].split(whereSeparator: \.isWhitespace).first ?? "")),
                  start.isFinite, end.isFinite, end > start else { continue }
            // A new '<' ends the previous attempt, so unfinished tags cannot
            // repeatedly scan the rest of the cue looking for a closing '>'.
            let text = rows.dropFirst(index + 1).joined(separator: "\n")
                .replacingOccurrences(of: "<[^<>]*>", with: "", options: .regularExpression)
                .replacingOccurrences(of: "&lt;", with: "<")
                .replacingOccurrences(of: "&gt;", with: ">")
                .replacingOccurrences(of: "&amp;", with: "&")
            cues.append(Cue(start: start, end: end, text: text))
        }
        return cues
    }
}
