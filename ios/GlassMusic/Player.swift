import Foundation
import AVFoundation
import MediaPlayer
import UIKit

@MainActor final class MusicPlayer: ObservableObject {
    @Published private(set) var current: Song?
    @Published private(set) var position: Double = 0
    @Published private(set) var duration: Double = 0
    @Published private(set) var playing = false
    @Published var shuffle = false
    @Published var repeatAll = false
    private let library: Library
    private let audio = AVPlayer()
    /// True while the current song waits for bytes from the PC.
    @Published private(set) var buffering = false
    private var remote: PCStream?
    private var lostAt: Date?
    private var detailed = false
    private var itemStatus: NSKeyValueObservation?
    private var itemDuration: NSKeyValueObservation?
    private var seeking = false
    private var seekRequest = UUID()
    private var clockTask: Task<Void, Never>?
    private var pendingSeek: Double?
    private var seekStarted = 0.0
    private var clockGeneration = UUID()
    private var tokens: [NSObjectProtocol] = []
    private var remoteTargets: [(MPRemoteCommand, Any)] = []
    private var context: [String] = []
    private var collection: String = "library"
    @Published private(set) var manualQueue: [String] = []
    @Published private(set) var automaticQueue: [String] = []
    private var currentWasManual = false
    private var historyManual: [Bool] = []
    private var upcoming: [String] = []
    private var heard: Set<String> = []
    private var history: [String] = []
    private var listenedPosition = 0.0
    private var listenedUptime = ProcessInfo.processInfo.systemUptime
    private var lastPersist: Double = 0
    private var interruptedPlaying = false
    init(library: Library) {
        self.library = library
        if let queue = library.state.queue { shuffle = queue.shuffle ?? false; repeatAll = queue.repeatAll ?? false; collection = queue.collection; context = queue.context; upcoming = queue.upcoming; automaticQueue = queue.upcoming; history = queue.history; heard = queue.heard; manualQueue = queue.manual ?? []; currentWasManual = queue.currentWasManual ?? false; historyManual = queue.historyManual ?? queue.history.map { _ in false } }
        if let id = library.state.currentId { current = library.state.songs.first { $0.id == id }; position = library.state.position; if let current { duration = library.playbackDuration(current) } }
        let center = NotificationCenter.default
        tokens.append(center.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: nil, queue: .main) { [weak self] notification in
            Task { @MainActor in guard let self, notification.object as? AVPlayerItem === self.audio.currentItem else { return }; self.next() }
        })
        tokens.append(center.addObserver(forName: .AVPlayerItemFailedToPlayToEndTime, object: nil, queue: .main) { [weak self] notification in
            Task { @MainActor in guard let self, let item = notification.object as? AVPlayerItem, self.remote?.item === item, self.audio.currentItem === item else { return }; self.streamFailed() }
        })
        tokens.append(center.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] notification in
            let reason = (notification.userInfo?[AVAudioSessionRouteChangeReasonKey] as? NSNumber)?.uintValue
            if reason == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue { Task { @MainActor in self?.pause() } }
        })
        tokens.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] notification in
            let type = (notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? NSNumber)?.uintValue
            let options = (notification.userInfo?[AVAudioSessionInterruptionOptionKey] as? NSNumber)?.uintValue ?? 0
            Task { @MainActor in
                guard let self else { return }
                if type == AVAudioSession.InterruptionType.began.rawValue { self.interruptedPlaying = self.playing; self.pause() }
                else if type == AVAudioSession.InterruptionType.ended.rawValue {
                    if self.interruptedPlaying && AVAudioSession.InterruptionOptions(rawValue: options).contains(.shouldResume) { self.resume() }
                    self.interruptedPlaying = false
                }
            }
        })
        library.catalogChanged = { [weak self] in self?.reconcile() }
        setupRemote()
    }
    private func activate() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playback, mode: .default, options: [])
        try session.setActive(true)
    }
    func play(_ song: Song, ids: [String], source: String = "library", from: Double = 0) {
        guard library.isPlayable(song) else { library.message = "Vincula tu PC o descarga esta canción para escucharla."; return }
        let byId = Dictionary(uniqueKeysWithValues: library.state.songs.map { ($0.id, $0) })
        let available = library.songOrder(for: source).apply(ids.compactMap { byId[$0] }).filter { library.isPlayable($0) }.map(\.id)
        context = available; collection = source; heard = []; history = []; historyManual = []; currentWasManual = false
        if shuffle { upcoming = available.filter { $0 != song.id }.shuffled() }
        else { upcoming = Array(available.dropFirst((available.firstIndex(of: song.id) ?? -1) + 1)) }
        start(song, from: from)
    }
    private func start(_ song: Song, from: Double = 0) {
        sampleListening(); library.listening.flush()
        let file = library.file(song.id)
        let stream = file == nil && library.isStreamable(song) ? library.connection?.stream(song) : nil
        guard file != nil || stream != nil else { library.message = "Vincula tu PC o descarga esta canción para escucharla."; return }
        lostAt = nil
        do {
            try activate()
            clockGeneration = UUID()
            clockTask?.cancel(); clockTask = nil
            let item: AVPlayerItem
            if let stream { item = stream.item }
            else if let file { item = AVPlayerItem(asset: AVURLAsset(url: file, options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])) }
            else { return }
            let previous = remote; remote = stream; defer { previous?.close() }
            let revision = library.state.files[song.id]?.revision ?? ""
            current = song; duration = library.playbackDuration(song); audio.replaceCurrentItem(with: item)
            itemStatus = item.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
                Task { @MainActor in
                    guard let self, self.audio.currentItem === item else { return }
                    if item.status == .failed {
                        if self.remote?.item === item { self.streamFailed() }
                        else { self.pause(); self.library.message = item.error?.localizedDescription ?? "No se pudo reproducir este archivo." }
                    }
                    else if item.status == .readyToPlay { self.resolveDuration(item, file: file, revision: revision); if let target = self.pendingSeek { self.pendingSeek = nil; self.performSeek(target) } }
                }
            }
            itemDuration = item.observe(\.duration, options: [.new]) { [weak self] item, _ in
                Task { @MainActor in self?.resolveDuration(item, file: file, revision: revision) }
            }
            seekRequest = UUID(); seeking = false; pendingSeek = nil
            position = max(0, from.isFinite ? from : 0)
            // A fresh item already starts at zero. Seeking before readyToPlay can
            // leave the seek gate waiting for a completion that never arrives.
            if position > 0 { pendingSeek = position }
            audio.play(); playing = true; lastPersist = position
            buffering = stream != nil
            observeClock(); persist(); nowPlaying()
            if stream != nil { library.connection?.prepare(song) }
        } catch { stream?.close(); library.message = error.localizedDescription; pause() }
    }
    /// The PC went away for longer than the buffer. Keep the place and continue when it returns.
    private func streamFailed() {
        let place = position, refused = remote?.refused
        pause()
        remote?.close(); remote = nil
        itemStatus = nil; itemDuration = nil; seekRequest = UUID(); seeking = false; pendingSeek = nil
        audio.replaceCurrentItem(with: nil)
        position = place; persist(); nowPlaying()
        if let refused { library.message = refused; return }
        lostAt = Date()
        library.message = "Tu PC dejó de responder. La canción seguirá sola si vuelve en los próximos minutos."
        library.connection?.wake()
    }
    /// Called when the PC answers again.
    func connectionRecovered() {
        guard let lost = lostAt else { return }
        lostAt = nil
        guard Date().timeIntervalSince(lost) < 600, !playing, let current, audio.currentItem == nil else { return }
        start(current, from: position)
    }
    func resume() {
        guard let song = current else { let list = library.playable; if let first = list.first { play(first, ids: list.map(\.id)) }; return }
        if audio.currentItem == nil { if context.isEmpty { context = library.songOrder(for: collection).apply(library.playable).map(\.id) }; start(song, from: library.state.files[song.id]?.duration != nil && duration > 0 && position >= duration - 0.5 ? 0 : position); return }
        if duration > 0 && position >= duration - 0.5 { seek(0) }
        do { try activate(); audio.play(); playing = true; observeClock(); nowPlaying() }
        catch { library.message = error.localizedDescription }
    }
    func pause() {
        sampleListening(); library.listening.flush()
        if !seeking, audio.currentItem?.status == .readyToPlay { position = bounded(audio.currentTime().seconds) }
        audio.pause(); playing = false; buffering = false; lostAt = nil
        clockGeneration = UUID()
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        clockTask?.cancel(); clockTask = nil
        persist(); nowPlaying()
    }
    func toggle() { playing ? pause() : resume() }
    func toggleShuffle() {
        shuffle.toggle()
        if shuffle { upcoming.shuffle() }
        else { let eligible = Set(upcoming); upcoming = context.filter { eligible.contains($0) } }
        persist()
    }
    func toggleRepeat() { repeatAll.toggle(); persist() }
    func unload(_ id: String) { if current?.id == id, remote == nil { pause(); itemStatus = nil; itemDuration = nil; seekRequest = UUID(); seeking = false; audio.replaceCurrentItem(with: nil) } }
    func seek(_ seconds: Double) {
        sampleListening()
        guard current != nil else { return }
        position = bounded(seconds)
        performSeek(position)
        persist(); nowPlaying()
    }
    private func bounded(_ seconds: Double) -> Double {
        let value = max(0, seconds.isFinite ? seconds : 0)
        return duration > 0 ? min(value, duration) : value
    }
    private func resolveDuration(_ item: AVPlayerItem, file: URL?, revision: String) {
        guard audio.currentItem === item, let current else { return }
        let actual = item.duration.seconds
        guard actual.isFinite, actual > 0 else { return }
        if abs(duration - actual) > 0.001 { duration = actual; if !seeking { position = bounded(position) }; nowPlaying() }
        if let file { library.recordPlaybackDuration(current.id, seconds: actual, file: file, revision: revision) }
    }
    private func performSeek(_ seconds: Double) {
        guard let item = audio.currentItem else { return }
        guard item.status == .readyToPlay else { pendingSeek = seconds; return }
        let request = UUID(); seekRequest = request; seeking = true; seekStarted = ProcessInfo.processInfo.systemUptime
        audio.seek(to: CMTime(seconds: seconds, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] finished in
            Task { @MainActor in
                guard let self, self.seekRequest == request, self.audio.currentItem === item else { return }
                self.seeking = false
                if finished { self.position = self.bounded(self.audio.currentTime().seconds) }
                self.listenedUptime = ProcessInfo.processInfo.systemUptime; self.listenedPosition = self.audio.currentTime().seconds
                self.persist(); self.nowPlaying()
            }
        }
    }
    func enqueue(_ id: String) {
        guard let song = library.song(id), library.isPlayable(song) else { library.message = "Vincula tu PC o descarga esta canción antes de añadirla a la cola."; return }
        manualQueue.append(id); persist()
    }
    func removeManual(at offsets: IndexSet) { for index in offsets.sorted(by: >) where manualQueue.indices.contains(index) { manualQueue.remove(at: index) }; persist() }
    func next() {
        if let current { if !currentWasManual { heard.insert(current.id) }; history.append(current.id); historyManual.append(currentWasManual) }
        while !manualQueue.isEmpty {
            let id = manualQueue.removeFirst()
            if let song = library.song(id), library.isPlayable(song) { currentWasManual = true; start(song); return }
        }
        currentWasManual = false
        if upcoming.isEmpty && repeatAll { heard = []; let available = Set(library.playable.map(\.id)); upcoming = context.filter { available.contains($0) }; if shuffle { upcoming.shuffle() } }
        while !upcoming.isEmpty {
            let id = upcoming.removeFirst()
            if let song = library.song(id), library.isPlayable(song) { start(song); return }
        }
        pause(); if current != nil { position = duration; persist(); nowPlaying() }
    }
    func previous() {
        if position > 3 || history.isEmpty { seek(0); return }
        if let current { if currentWasManual { manualQueue.insert(current.id, at: 0) } else { upcoming.insert(current.id, at: 0) } }
        let id = history.removeLast(); heard.remove(id)
        currentWasManual = historyManual.popLast() ?? false
        if let song = library.state.songs.first(where: { $0.id == id }) { start(song) }
    }
    func updateSearch(source: String, ids: [String]) { if collection == source { reconcile(ids: ids) } }
    private func reconcile(ids provided: [String]? = nil) {
        let requested: [String]
        if let supplied = provided { requested = supplied }
        else if collection.hasPrefix("playlist:") {
            let playlists: [Playlist] = library.state.playlists + library.state.localPlaylists
            let playlist: Playlist? = playlists.first(where: { "playlist:" + $0.id == collection })
            requested = playlist?.trackIds ?? []
        } else if collection == "favorites" { requested = library.state.songs.filter(\.favorite).map(\.id) }
        else { requested = library.state.songs.map(\.id) }
        let byId = Dictionary(uniqueKeysWithValues: library.state.songs.map { ($0.id, $0) })
        let ids = library.songOrder(for: collection).apply(requested.compactMap { byId[$0] }).filter { library.isPlayable($0) }.map(\.id)
        let old = Set(context); context = ids
        let eligible = Set(upcoming)
        let additions = ids.filter { !old.contains($0) && !heard.contains($0) && $0 != current?.id }
        let newcomers = Set(additions)
        let eligibleIds = Set(ids)
        if shuffle { upcoming = upcoming.filter { eligibleIds.contains($0) } + additions.shuffled() }
        else { upcoming = ids.filter { eligible.contains($0) || newcomers.contains($0) } }
        if let current, let refreshed = library.state.songs.first(where: { $0.id == current.id }) { self.current = refreshed }
        persist()
    }
    func persist() { automaticQueue = upcoming; library.remember(current?.id, position: position, queue: PhoneQueue(shuffle: shuffle, repeatAll: repeatAll, collection: collection, context: context, upcoming: upcoming, history: Array(history.suffix(200)), heard: heard, manual: manualQueue, currentWasManual: currentWasManual, historyManual: Array(historyManual.suffix(200)))) }
    func detailedLyrics(_ visible: Bool) { detailed = visible; if playing { observeClock() } }
    private func sampleListening() {
        let uptime = ProcessInfo.processInfo.systemUptime
        let actual = audio.currentTime().seconds
        let elapsed = uptime - listenedUptime, delta = actual - listenedPosition
        if playing, audio.timeControlStatus == .playing, let id = current?.id, elapsed > 0, elapsed <= 86400, delta > 0, abs(delta - elapsed) < 2 {
            library.listening.record(id: id, seconds: min(delta, elapsed))
        }
        listenedUptime = uptime; listenedPosition = actual.isFinite ? actual : 0
    }
    private func observeClock() {
        listenedUptime = ProcessInfo.processInfo.systemUptime; listenedPosition = audio.currentTime().seconds

        clockTask?.cancel()
        let generation = UUID(); clockGeneration = generation
        let item = audio.currentItem
        let interval: UInt64 = detailed ? 100_000_000 : 500_000_000
        clockTask = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(nanoseconds: interval) } catch { return }
                guard let self, self.playing, self.clockGeneration == generation, self.audio.currentItem === item else { return }
                // Always sample the native clock. The display never increments its own timer.
                // A canceled/failed seek must not freeze every subsequent clock sample.
                if self.seeking {
                    if ProcessInfo.processInfo.systemUptime - self.seekStarted < 5 { continue }
                    self.seekRequest = UUID(); self.seeking = false
                }
                let waiting = self.remote != nil && self.audio.timeControlStatus == .waitingToPlayAtSpecifiedRate
                if self.buffering != waiting { self.buffering = waiting }
                let seconds = self.audio.currentTime().seconds
                guard seconds.isFinite else { continue }
                if let item, item.duration.seconds.isFinite, item.duration.seconds > 0 { self.duration = item.duration.seconds }
                self.sampleListening(); self.position = self.bounded(seconds)
                if abs(self.position - self.lastPersist) >= 10 { self.lastPersist = self.position; self.persist(); self.nowPlaying() }
            }
        }
    }

    private func nowPlaying() {
        guard let current else { MPNowPlayingInfoCenter.default().nowPlayingInfo = nil; return }
        var info: [String: Any] = [MPMediaItemPropertyTitle: current.title, MPMediaItemPropertyArtist: current.artist, MPMediaItemPropertyAlbumTitle: current.album, MPMediaItemPropertyPlaybackDuration: duration, MPNowPlayingInfoPropertyElapsedPlaybackTime: position, MPNowPlayingInfoPropertyPlaybackRate: playing ? 1.0 : 0.0]
        if let image = library.cover(current.id) { info[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: image.size) { _ in image } }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }
    private func setupRemote() {
        let center = MPRemoteCommandCenter.shared()
        func add(_ command: MPRemoteCommand, action: @escaping () -> Void) {
            command.isEnabled = true
            let target = command.addTarget { _ in Task { @MainActor in action() }; return .success }
            remoteTargets.append((command, target))
        }
        add(center.playCommand) { [weak self] in self?.resume() }; add(center.pauseCommand) { [weak self] in self?.pause() }
        add(center.togglePlayPauseCommand) { [weak self] in self?.toggle() }
        add(center.nextTrackCommand) { [weak self] in self?.next() }; add(center.previousTrackCommand) { [weak self] in self?.previous() }
        let target = center.changePlaybackPositionCommand.addTarget { [weak self] event in
            guard let event = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            Task { @MainActor in self?.seek(event.positionTime) }; return .success
        }
        remoteTargets.append((center.changePlaybackPositionCommand, target))
    }
}
