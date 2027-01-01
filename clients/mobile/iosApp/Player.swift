import AVFoundation
import MediaPlayer
import SwarmKit
import UIKit

private final class Picture: UIView {
    override class var layerClass: AnyClass { AVPlayerLayer.self }
    let captions = UILabel()

    init(player: AVPlayer) {
        super.init(frame: .zero)
        (layer as? AVPlayerLayer)?.player = player
        captions.numberOfLines = 0
        captions.textAlignment = .center
        captions.font = .preferredFont(forTextStyle: .title3)
        captions.adjustsFontForContentSizeCategory = true
        captions.textColor = .white
        captions.backgroundColor = UIColor.black.withAlphaComponent(0.75)
        captions.translatesAutoresizingMaskIntoConstraints = false
        addSubview(captions)
        NSLayoutConstraint.activate([
            captions.centerXAnchor.constraint(equalTo: centerXAnchor),
            captions.widthAnchor.constraint(lessThanOrEqualTo: safeAreaLayoutGuide.widthAnchor, multiplier: 0.85),
            captions.bottomAnchor.constraint(equalTo: safeAreaLayoutGuide.bottomAnchor, constant: -90)
        ])
    }

    required init?(coder: NSCoder) { fatalError() }
}

/// Seconds of waiting before asking whether the session still exists, and before giving up.
private let asksAfter = 5
private let givesUpAfter = 45

final class Player: NSObject, IosPlayer {
    private let video: Bool
    private let player = AVQueuePlayer()
    private lazy var view = Picture(player: player)
    private var events: IosEvents?
    private var media: IosMedia?
    private var next: IosMedia?
    private var queued: AVPlayerItem?
    private var item: AVPlayerItem?
    private var repeated = false
    private var wantsPlay = false
    /// Playing when a network check took the item away.
    private var held = false
    /// A call stopped it, also when the item was replaced since.
    private var interrupted = false
    private var reportedFailure = false
    private var checkingStream = false
    /// Where it is heading, in seconds, until the player is there.
    private var target: Double?
    private var seekGeneration = 0
    /// Where a newly opened item should be, until it is seen playing from there.
    private var opening: Double?
    private var reopened = 0
    private var timeObserver: Any?
    private var statusObserver: NSKeyValueObservation?
    private var queuedObserver: NSKeyValueObservation?
    private var observers = [NSObjectProtocol]()
    private var audioGroup: AVMediaSelectionGroup?
    private var subtitleGroup: AVMediaSelectionGroup?
    private var selected: String?
    private var subtitleTask: Task<Void, Never>?
    private var cues = [Cue]()
    private var artworkTask: URLSessionDataTask?
    private var commands = [(MPRemoteCommand, Any)]()
    private var nowPlaying = [String: Any]()
    /// AVPlayer says nothing while it waits, so this does. Ticks are counted and
    /// not time, which also passes while iOS has the app suspended.
    private var clock: Timer?
    private var waited = 0

    init(video: Bool) {
        self.video = video
        super.init()
        repeatOne(enabled: false)
        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: nil, queue: .main) { [weak self] note in
            guard let self, let media = self.media, note.object as? AVPlayerItem === self.item else { return }
            if self.repeated {
                self.seek(position: 0)
            } else if let queued = self.queued, let next = self.next {
                if self.player.currentItem !== queued { self.player.advanceToNextItem() }
                self.next = nil
                self.queued = nil
                self.queuedObserver = nil
                self.events?.advanced(id: next.id)
                self.observe(queued, next)
            } else {
                self.clock?.invalidate()
                self.clock = nil
                self.events?.ended(id: media.id)
            }
        })
        observers.append(center.addObserver(forName: .AVPlayerItemFailedToPlayToEndTime, object: nil, queue: .main) { [weak self] note in
            if let self, note.object as? AVPlayerItem === self.item { self.fail() }
        })
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] note in
            self?.interrupt(note)
        })
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] note in
            if note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue {
                self?.interrupted = false
                self?.events?.paused()
            }
        })
        timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 0.25, preferredTimescale: 600),
                                                       queue: .main) { [weak self] _ in self?.progress() }
    }

    deinit {
        clock?.invalidate()
        if let timeObserver { player.removeTimeObserver(timeObserver) }
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        commands.forEach { $0.0.removeTarget($0.1) }
    }

    func attach(events: IosEvents) { self.events = events }
    func picture() -> UIView { view }

    func fullscreen(enabled: Bool, landscape: Bool) {
        guard video else { return }
        let scene = view.window?.windowScene ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        guard let scene else { return }
        scene.keyWindow?.rootViewController?.setNeedsStatusBarAppearanceUpdate()
        if UIDevice.current.userInterfaceIdiom == .phone {
            scene.requestGeometryUpdate(.iOS(interfaceOrientations: landscape ? .landscape : .allButUpsideDown))
        }
    }

    private func make(_ media: IosMedia) -> AVPlayerItem? {
        guard let url = URL(string: media.url), url.host == "127.0.0.1", url.scheme == "http" else { return nil }
        let item = AVPlayerItem(url: url)
        item.preferredPeakBitRate = Double(media.bitrate)
        return item
    }

    func load(media: IosMedia, position: Int64, play: Bool) {
        stop(comingBack: true)
        held = false
        guard let item = make(media) else { events?.failed(id: media.id); return }
        player.insert(item, after: nil)
        observe(item, media, from: position)
        if play { self.play() }
    }

    func queue(media: IosMedia?) {
        if let queued, player.currentItem !== queued { player.remove(queued) }
        queued = nil
        queuedObserver = nil
        next = nil
        guard let media, let item = make(media), player.canInsert(item, after: player.currentItem) else { return }
        player.insert(item, after: player.currentItem)
        queued = item
        next = media
        queuedObserver = item.observe(\.status, options: [.new]) { [weak self, weak item] _, _ in
            DispatchQueue.main.async {
                guard let self, let item, self.queued === item, item.status == .readyToPlay else { return }
                item.seek(to: .zero, toleranceBefore: .zero, toleranceAfter: .zero, completionHandler: nil)
            }
        }
    }

    /// A title still being converted. AVPlayer takes it for live and starts at
    /// its end, so every item is sent to its place once ready. The length may
    /// not be known by then, and iOS 26 can still move to the end afterwards,
    /// which `keepOpening` undoes.
    private func growing(_ item: AVPlayerItem) -> Bool { item.duration.isIndefinite }

    private func observe(_ item: AVPlayerItem, _ media: IosMedia, from position: Int64 = 0) {
        self.item = item
        self.media = media
        reportedFailure = false
        checkingStream = false
        waited = 0
        opening = Double(position) / 1000
        reopened = 0
        target = item.status == .readyToPlay ? nil : Double(position) / 1000
        statusObserver = item.observe(\.status, options: [.initial, .new]) { [weak self, weak item] _, _ in
            DispatchQueue.main.async {
                guard let self, let item, self.item === item else { return }
                if item.status == .failed { self.fail() }
                if item.status == .readyToPlay {
                    if let target = self.target { self.move(to: Int64(target * 1000)) }
                    self.tracks(item, media)
                }
            }
        }
        if !video { publish(media) }
    }

    func play() {
        guard media != nil else { return }
        wantsPlay = true
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: video ? .moviePlayback : .default)
            try session.setActive(true)
        } catch {
            events?.paused()
            return
        }
        interrupted = false
        waited = 0
        if clock == nil {
            let clock = Timer(timeInterval: 1, repeats: true) { [weak self] _ in self?.tick() }
            RunLoop.main.add(clock, forMode: .common)
            self.clock = clock
        }
        // Reaching the target plays.
        if target == nil { player.play() }
        if video { UIApplication.shared.isIdleTimerDisabled = true }
        progress()
    }

    func pause() {
        wantsPlay = false
        player.pause()
        if video { UIApplication.shared.isIdleTimerDisabled = false }
        progress()
    }

    func seek(position: Int64) {
        opening = nil
        move(to: position)
    }

    private func move(to position: Int64) {
        guard let item else { return }
        target = Double(position) / 1000
        guard item.status == .readyToPlay else { return }
        seekGeneration += 1
        let generation = seekGeneration
        let time = CMTime(value: position, timescale: 1000)
        player.seek(to: time, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self, weak item] finished in
            DispatchQueue.main.async {
                guard let self, self.item === item, self.seekGeneration == generation else { return }
                self.target = nil
                if !finished { self.fail(); return }
                if self.wantsPlay { self.play() }
                self.progress()
            }
        }
    }

    func repeatOne(enabled: Bool) {
        repeated = enabled
        player.actionAtItemEnd = enabled || video ? .none : .advance
    }

    func stop(comingBack: Bool) {
        let active = media != nil
        media = nil
        item = nil
        next = nil
        queued = nil
        queuedObserver = nil
        held = comingBack && (held || wantsPlay)
        if !comingBack { interrupted = false }
        target = nil
        opening = nil
        wantsPlay = false
        statusObserver = nil
        clock?.invalidate()
        clock = nil
        player.pause()
        player.removeAllItems()
        audioGroup = nil
        subtitleGroup = nil
        selected = nil
        cues = []
        subtitleTask?.cancel()
        artworkTask?.cancel()
        if video {
            view.captions.text = nil
            UIApplication.shared.isIdleTimerDisabled = false
        } else if !comingBack {
            commands.forEach { $0.0.removeTarget($0.1) }
            commands.removeAll()
            nowPlaying.removeAll()
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
        }
        if active && !comingBack {
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    private func fail() {
        guard !reportedFailure, let item, let media else { return }
        reportedFailure = true
        Task { @MainActor in
            // The loopback proxy can answer 503 while reconnecting. Wait for
            // the server's answer before deciding whether to reopen the title.
            let deadline = Date().addingTimeInterval(Double(givesUpAfter - waited))
            repeat {
                let status = await streamStatus(media)
                guard self.item === item else { return }
                if status == 404 || status == 410 {
                    events?.expired(id: media.id)
                    return
                }
                if let status, ![500, 502, 503, 504].contains(status) { break }
                if Date() >= deadline { break }
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            } while self.item === item && Date() < deadline
            if self.item === item { events?.failed(id: media.id) }
        }
    }

    /// AVPlayer hides the server's answer, or just keeps waiting, so ask again.
    private func streamStatus(_ media: IosMedia) async -> Int? {
        guard let url = URL(string: media.url) else { return nil }
        var request = URLRequest(url: url, timeoutInterval: 10)
        request.setValue("bytes=0-0", forHTTPHeaderField: "Range")
        guard let (body, response) = try? await PrivateSession.shared.bytes(for: request) else { return nil }
        body.task.cancel()
        return (response as? HTTPURLResponse)?.statusCode
    }

    private var waiting: Bool { wantsPlay && (target != nil || player.timeControlStatus != .playing) }

    private func tick() {
        progress()
        guard waiting, let media, let item else { waited = 0; return }
        waited += 1
        if waited >= givesUpAfter {
            fail()
        } else if waited % asksAfter == 0 && !checkingStream && !reportedFailure {
            checkingStream = true
            Task { @MainActor in
                let status = await streamStatus(media)
                guard self.item === item else { return }
                checkingStream = false
                if !reportedFailure && (status == 404 || status == 410) {
                    reportedFailure = true
                    events?.expired(id: media.id)
                }
            }
        }
    }

    /// Playback cannot get this far past the start without being seen on the
    /// way, so AVPlayer jumped. Sends it back, a few times at most.
    private func keepOpening() {
        guard let start = opening, target == nil else { return }
        let now = player.currentTime().seconds
        if now > start + 5 && reopened < 3 {
            reopened += 1
            move(to: Int64(start * 1000))
        } else if now > start + 3 && player.timeControlStatus == .playing {
            opening = nil
        }
    }

    private func progress() {
        keepOpening()
        guard let media, let item else { return }
        let seconds = target ?? player.currentTime().seconds
        // While a title is being converted, its length is what is ready so far.
        let duration = !growing(item) ? item.duration.seconds
            : item.seekableTimeRanges.last?.timeRangeValue.end.seconds ?? .nan
        let buffering = waiting
        let position = seconds.isFinite ? min(1e12, max(0, seconds)) : 0
        let length = duration.isFinite && duration > 0 && duration < 1e12 ? duration : -1
        events?.progress(id: media.id, position: Int64(position * 1000), duration: Int64(length * 1000),
                         playing: wantsPlay, buffering: buffering)
        if video {
            let text = Cue.shown(cues, at: position)
            view.captions.text = text.isEmpty ? nil : text
        } else {
            nowPlaying[MPNowPlayingInfoPropertyElapsedPlaybackTime] = position
            nowPlaying[MPNowPlayingInfoPropertyPlaybackRate] = player.rate
            if length > 0 { nowPlaying[MPMediaItemPropertyPlaybackDuration] = length }
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nowPlaying
        }
    }

    private func interrupt(_ note: Notification) {
        guard let type = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt else { return }
        if type == AVAudioSession.InterruptionType.began.rawValue {
            interrupted = interrupted || wantsPlay || held
            held = false
            events?.paused()
        } else {
            let options = note.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
            if interrupted && AVAudioSession.InterruptionOptions(rawValue: options).contains(.shouldResume) {
                events?.resume()
            }
            interrupted = false
        }
    }

    private func publish(_ media: IosMedia) {
        nowPlaying = [MPMediaItemPropertyTitle: media.title, MPMediaItemPropertyArtist: media.artist ?? ""]
        if let address = media.artwork, let url = URL(string: address) {
            artworkTask = PrivateSession.shared.dataTask(with: url) { [weak self] data, _, _ in
                guard let data, let image = UIImage(data: data) else { return }
                DispatchQueue.main.async {
                    guard let self, self.media === media else { return }
                    self.nowPlaying[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: image.size) { _ in image }
                    self.progress()
                }
            }
            artworkTask?.resume()
        }
        guard commands.isEmpty else { return }
        let center = MPRemoteCommandCenter.shared()
        func bind(_ command: MPRemoteCommand, _ action: @escaping (Player, IosMedia) -> Void) {
            command.isEnabled = true
            let target = command.addTarget { [weak self] _ in
                DispatchQueue.main.async {
                    guard let self, let media = self.media else { return }
                    action(self, media)
                }
                return .success
            }
            commands.append((command, target))
        }
        bind(center.playCommand) { owner, _ in owner.events?.resume() }
        bind(center.pauseCommand) { owner, _ in owner.events?.paused() }
        bind(center.togglePlayPauseCommand) { owner, _ in
            if owner.wantsPlay { owner.events?.paused() } else { owner.events?.resume() }
        }
        bind(center.nextTrackCommand) { owner, item in owner.events?.skip(id: item.id, forward: true) }
        bind(center.previousTrackCommand) { owner, item in owner.events?.skip(id: item.id, forward: false) }
    }

    private func tracks(_ item: AVPlayerItem, _ media: IosMedia) {
        guard video else { return }
        Task { @MainActor in
            let audio = try? await item.asset.loadMediaSelectionGroup(for: .audible)
            let subtitle = try? await item.asset.loadMediaSelectionGroup(for: .legible)
            guard self.item === item else { return }
            audioGroup = audio
            subtitleGroup = subtitle
            if let index = audio?.options.firstIndex(where: { $0.locale?.languageCode == (media.audio ?? "en") }) {
                self.audio(id: String(index))
            }
            let language = media.subtitle
            let external = media.subtitles.first(where: { $0.language == language })
            let embedded = subtitle?.options.firstIndex(where: { $0.locale?.languageCode == language })
            subtitles(id: external?.id ?? embedded.map { "embedded-\($0)" })
        }
    }

    private func choices(_ group: AVMediaSelectionGroup?, prefix: String) -> [IosTrack] {
        guard let group, let item else { return [] }
        let choice = item.currentMediaSelection.selectedMediaOption(in: group)
        return group.options.enumerated().map { index, option in
            IosTrack(id: prefix + String(index), label: option.displayName, language: option.locale?.languageCode,
                     selected: option == choice, url: nil)
        }
    }

    private func sendTracks() {
        guard let media else { return }
        let external = media.subtitles.map {
            IosTrack(id: $0.id, label: $0.label, language: $0.language, selected: selected == $0.id, url: $0.url)
        }
        events?.tracks(id: media.id, audio: choices(audioGroup, prefix: ""),
                       subtitles: choices(subtitleGroup, prefix: "embedded-") + external)
    }

    func audio(id: String) {
        guard let group = audioGroup, let index = Int(id), group.options.indices.contains(index) else { return }
        item?.select(group.options[index], in: group)
        sendTracks()
    }

    func subtitles(id: String?) {
        selected = id
        cues = []
        view.captions.text = nil
        subtitleTask?.cancel()
        if let group = subtitleGroup { item?.select(nil, in: group) }
        if let id, let media, let text = media.subtitles.first(where: { $0.id == id })?.url, let url = URL(string: text) {
            // The shared session also delivers pairing and service replies.
            // Keep parsing off both its delegate queue and the main actor.
            subtitleTask = Task.detached(priority: .userInitiated) { [weak self] in
                guard let (data, _) = try? await PrivateSession.shared.data(from: url),
                      !Task.isCancelled else { return }
                let cues = Cue.parse(data)
                await self?.showCaptions(cues)
            }
        } else if let id, let group = subtitleGroup, let index = Int(id.dropFirst("embedded-".count)),
                  group.options.indices.contains(index) {
            item?.select(group.options[index], in: group)
        }
        sendTracks()
    }

    @MainActor private func showCaptions(_ cues: [Cue]) {
        // Changing tracks or stopping cancels the task, even if the same
        // track has since been selected again.
        guard !Task.isCancelled else { return }
        self.cues = cues
        progress()
    }
}
