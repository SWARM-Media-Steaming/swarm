// Stands in for the SwarmKit framework, so the test needs no Kotlin build: the part of
// clients/mobile/shared/src/iosMain/.../IosEngine.kt that Player.swift uses.
// Keep it in step when that interface changes.
import UIKit
public final class IosTrack: NSObject {
    public let id: String, label: String, language: String?, selected: Bool, url: String?
    public init(id: String, label: String, language: String?, selected: Bool, url: String?) {
        self.id = id; self.label = label; self.language = language; self.selected = selected; self.url = url
    }
}
public final class IosMedia: NSObject {
    public let id: String, url: String, title: String, artist: String?, artwork: String?, bitrate: Int64
    public let audio: String?, subtitle: String?, subtitles: [IosTrack]
    public init(id: String, url: String, title: String = "Film", artist: String? = nil, artwork: String? = nil, bitrate: Int64 = 0,
                audio: String? = nil, subtitle: String? = nil, subtitles: [IosTrack] = []) {
        self.id = id; self.url = url; self.title = title; self.artist = artist; self.artwork = artwork; self.bitrate = bitrate
        self.audio = audio; self.subtitle = subtitle; self.subtitles = subtitles
    }
}
open class IosEvents: NSObject {
    open func progress(id: String, position: Int64, duration: Int64, playing: Bool, buffering: Bool) {}
    open func tracks(id: String, audio: [IosTrack], subtitles: [IosTrack]) {}
    open func ended(id: String) {}
    open func advanced(id: String) {}
    open func expired(id: String) {}
    open func failed(id: String) {}
    open func skip(id: String, forward: Bool) {}
    open func paused() {}
    open func resume() {}
}
public protocol IosPlayer {
    func attach(events: IosEvents)
    func load(media: IosMedia, position: Int64, play: Bool)
    func queue(media: IosMedia?)
    func play()
    func pause()
    func seek(position: Int64)
    func repeatOne(enabled: Bool)
    func audio(id: String)
    func subtitles(id: String?)
    func stop(comingBack: Bool)
    func picture() -> UIView
    func fullscreen(enabled: Bool, landscape: Bool)
}
