// Shows the subtitle file of one stream with the app's Player.swift, laid out
// and drawn as on a phone, then switches it off as a viewer would. Prints what
// the label said and whether it was cleared, both from the main thread.
import SwarmKit
import UIKit

enum PrivateSession { static let shared = URLSession.shared }

let url = CommandLine.arguments[1]
let track = IosTrack(id: "sidecar", label: "English", language: "en", selected: false, url: url + ".vtt")
let player = Player(video: true)
let screen = player.picture()
screen.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
let label = screen.subviews.compactMap { $0 as? UILabel }.first!

func draw() {
    screen.layoutIfNeeded()
    _ = UIGraphicsImageRenderer(bounds: screen.bounds).image { screen.layer.render(in: $0.cgContext) }
}

player.load(media: IosMedia(id: "session", url: url + ".wav", subtitles: [track]), position: 0, play: false)
DispatchQueue.main.async {
    player.subtitles(id: track.id)
    Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { timer in
        guard let text = label.text else { return }
        timer.invalidate()
        draw()
        player.subtitles(id: nil)
        draw()
        print(text.prefix(5), label.text == nil ? "cleared" : "still shown")
        exit(0)
    }
}
RunLoop.main.run()
