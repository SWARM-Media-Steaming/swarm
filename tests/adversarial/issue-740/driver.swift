// Plays one stream with the app's real Player.swift and prints what the app
// would hear from it, one JSON object a line. Orders arrive on standard input.
import AVFAudio
import SwarmKit
import UIKit

enum PrivateSession { static let shared = URLSession.shared }

func say(_ event: String, _ more: [String: Any] = [:]) {
    var line = more
    line["event"] = event
    let data = try! JSONSerialization.data(withJSONObject: line)
    FileHandle.standardOutput.write(data + Data("\n".utf8))
}

let player = Player(video: false)
let media = IosMedia(id: "session", url: CommandLine.arguments[1])
var position: Int64 = 0

/// What IosEngine does with the events that ask for something.
final class Heard: IosEvents {
    override func progress(id: String, position now: Int64, duration: Int64, playing: Bool, buffering: Bool) {
        position = now
        say("progress", ["position": now, "duration": duration, "playing": playing, "buffering": buffering])
    }
    override func ended(id: String) { say("ended") }
    override func expired(id: String) { say("expired") }
    override func failed(id: String) { say("failed") }
    override func paused() { say("paused"); player.pause() }
    override func resume() { say("resume"); player.play() }
}

func interruption(_ info: [String: UInt]) {
    NotificationCenter.default.post(name: AVAudioSession.interruptionNotification, object: nil, userInfo: info)
}

func obey(_ order: String) {
    switch order {
    case "play": player.play()
    case "pause": player.pause()
    case "network-changed":
        // IosEngine.hold, then IosEngine.restore, for a player that is paused.
        player.pause()
        player.stop(comingBack: true)
        player.load(media: media, position: position, play: false)
        player.queue(media: nil)
    case "call-begins":
        interruption([AVAudioSessionInterruptionTypeKey: AVAudioSession.InterruptionType.began.rawValue])
    case "call-ends":
        interruption([AVAudioSessionInterruptionTypeKey: AVAudioSession.InterruptionType.ended.rawValue,
                      AVAudioSessionInterruptionOptionKey: AVAudioSession.InterruptionOptions.shouldResume.rawValue])
    default: exit(0)
    }
    say("did " + order)
}

let heard = Heard()
player.attach(events: heard)
player.load(media: media, position: 0, play: true)
Thread {
    while let order = readLine() { DispatchQueue.main.async { obey(order) } }
    exit(0)
}.start()
RunLoop.main.run()
