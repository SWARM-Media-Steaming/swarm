// Prints the text of the first caption the app's Captions.swift finds in a file.
import Foundation

let data = try! Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
print(Cue.parse(data).first?.text ?? "nothing")
