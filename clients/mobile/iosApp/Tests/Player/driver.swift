// Runs the app's Player.swift on one stream and prints what the app would hear
// from it, one JSON object a line. The rest of the arguments are orders.
import AVFAudio
import SwarmKit
import UIKit

enum PrivateSession { static let shared = URLSession.shared }

func say(_ event: String, _ more: [String: Any] = [:]) {
    let line = more.merging(["event": event]) { old, _ in old }
    FileHandle.standardOutput.write(try! JSONSerialization.data(withJSONObject: line) + Data("\n".utf8))
}

let video = CommandLine.arguments.dropFirst(2).first == "captions"
let player = Player(video: video)
let url = CommandLine.arguments[1]
let track = IosTrack(id: "sidecar", label: "English", language: "en", selected: false, url: url + ".vtt")
let media = IosMedia(id: "session", url: url, subtitle: video ? "en" : nil, subtitles: video ? [track] : [])

final class Heard: IosEvents {
    override func progress(id: String, position: Int64, duration: Int64, playing: Bool, buffering: Bool) {
        say("progress", ["position": position, "duration": duration, "buffering": buffering])
    }
    override func expired(id: String) { say("expired") }
    override func failed(id: String) { say("failed") }
    override func paused() { player.pause() }
    override func resume() { say("resume") }
}

func call(_ type: AVAudioSession.InterruptionType, _ options: AVAudioSession.InterruptionOptions = []) {
    NotificationCenter.default.post(name: AVAudioSession.interruptionNotification, object: nil, userInfo: [
        AVAudioSessionInterruptionTypeKey: type.rawValue, AVAudioSessionInterruptionOptionKey: options.rawValue
    ])
}

let heard = Heard()
player.attach(events: heard)
player.load(media: media, position: 0, play: !video)
DispatchQueue.main.async {
    if video {
        player.subtitles(id: track.id)
        let label = player.picture().subviews.compactMap { $0 as? UILabel }.first
        Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { timer in
            guard let text = label?.text else { return }
            timer.invalidate()
            player.subtitles(id: nil)
            say("captions", ["text": text, "cleared": label?.text == nil])
        }
        return
    }
    for order in CommandLine.arguments.dropFirst(2) {
        switch order {
        case "pause": player.pause()
        case "hold": player.stop(comingBack: true)
        case "restore": player.load(media: media, position: 0, play: false)
        case "call-begins": call(.began)
        case "call-ends": call(.ended)
        default: call(.ended, .shouldResume)
        }
    }
    say("done")
}
RunLoop.main.run()
