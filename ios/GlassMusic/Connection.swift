import Foundation
import AVFoundation
import UIKit

/// Keeps the pairing usable without the user reconnecting: checks the PC, finds it again
/// when the router changes its address, and serves songs that are not downloaded.
@MainActor final class PCConnection: ObservableObject {
    enum Status { case unlinked, connecting, online, offline, rejected }
    @Published private(set) var status: Status = .unlinked {
        didSet { if let library, library.online != (status == .online) { library.online = status == .online } }
    }
    /// Every successful check, and the moments when it is worth syncing.
    var answered: (() -> Void)?
    var connected: (() -> Void)?
    var isPlaying: () -> Bool = { false }
    private weak var library: Library?
    private var loop: Task<Void, Never>?
    private var checking = false
    private var client: LANClient?
    private var clientKey = ""
    private var token: (server: String, value: String)?
    private var nextScan = Date.distantPast
    private var scanDelay: TimeInterval = 30
    private var scannedAddress = ""
    private var unavailableCovers: Set<String> = []
    private var loadingCovers: Set<String> = []
    private weak var activeStream: PCStream?

    init(library: Library) { self.library = library }
    var label: String {
        switch status {
        case .unlinked: return "Sin PC vinculada"
        case .connecting: return "Buscando tu PC…"
        case .online: return "Conectada · tu música suena sin descargarla"
        case .offline: return "Tu PC no responde. Se reconectará sola."
        case .rejected: return "La PC ya no reconoce este iPhone. Vincúlalo otra vez."
        }
    }
    func start() {
        guard loop == nil else { wake(); return }
        loop = Task { [weak self] in
            while !Task.isCancelled {
                await self?.check()
                let seconds: UInt64 = self?.status == .online ? 20 : 8
                do { try await Task.sleep(nanoseconds: seconds * 1_000_000_000) } catch { return }
            }
        }
    }
    func wake() { Task { await check() } }
    /// Called after pairing or unlinking so an old credential is never reused.
    func linkChanged() {
        client = nil; clientKey = ""; token = nil; unavailableCovers = []
        nextScan = .distantPast; scanDelay = 30
        status = library?.state.link == nil ? .unlinked : .connecting
        wake()
    }
    private func credentials() -> (Link, String)? {
        guard let link = library?.state.link else { return nil }
        if let token, token.server == link.serverId { return (link, token.value) }
        guard let value = try? DeviceKeychain.read(link.serverId) else { return nil }
        token = (link.serverId, value)
        return (link, value)
    }
    private func currentClient() -> LANClient? {
        guard let (link, token) = credentials() else { return nil }
        let key = "\(link.serverId)|\(link.host)|\(link.port)"
        if let client, clientKey == key { return client }
        let created = LANClient(link: link, token: token)
        client = created; clientKey = key
        return created
    }
    private func check() async {
        guard !checking else { return }
        guard library?.state.link != nil else { status = .unlinked; return }
        checking = true; defer { checking = false }
        guard let client = currentClient() else { status = .rejected; return }
        let server = client.link.serverId
        if status == .unlinked { status = .connecting }
        var result = await client.ping(playing: isPlaying())
        if result == .unreachable, let host = await relocate(from: client.link), library?.state.link?.serverId == server {
            var link = client.link; link.host = host
            do { try library?.setLink(link); activeStream?.move(to: host); result = .online } catch {}
        }
        // The user may have unlinked or paired again while the network request was running.
        guard library?.state.link?.serverId == server, clientKey.hasPrefix(server) else { return }
        switch result {
        case .online:
            let recovered = status != .online
            status = .online; scanDelay = 30; nextScan = .distantPast
            answered?()
            if recovered || Date().timeIntervalSince(library?.state.lastSync ?? .distantPast) > 600 { connected?() }
        case .rejected: status = .rejected
        case .unreachable: status = .offline
        }
    }
    /// Looks for the same PC in this iPhone's own network. TLS pinning rejects any other
    /// computer before the credential is sent. The wait doubles to avoid insisting.
    private func relocate(from link: Link) async -> String? {
        guard let own = Self.wifiAddress(), PairingCode.privateIPv4(own) else { return nil }
        if own != scannedAddress { scannedAddress = own; nextScan = .distantPast; scanDelay = 30 }
        guard Date() >= nextScan, let (_, token) = credentials() else { return nil }
        nextScan = Date().addingTimeInterval(scanDelay); scanDelay = min(scanDelay * 2, 1800)
        let prefix = own.split(separator: ".").prefix(3).joined(separator: ".")
        let hosts = (1...254).map { "\(prefix).\($0)" }.filter { $0 != own && $0 != link.host }
        return await withTaskGroup(of: String?.self) { group in
            var pending = hosts.makeIterator()
            func probe(_ host: String) {
                group.addTask {
                    var candidate = link; candidate.host = host
                    return await LANClient(link: candidate, token: token).ping(playing: false, timeout: 1.5) == .online ? host : nil
                }
            }
            for _ in 0..<32 { if let host = pending.next() { probe(host) } }
            while let found = await group.next() {
                if let found { group.cancelAll(); return found }
                if let host = pending.next() { probe(host) }
            }
            return nil
        }
    }
    nonisolated static func wifiAddress() -> String? {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0, let first = list else { return nil }
        defer { freeifaddrs(list) }
        for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
            guard let address = entry.pointee.ifa_addr, address.pointee.sa_family == UInt8(AF_INET),
                  String(cString: entry.pointee.ifa_name) == "en0" else { continue }
            var name = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(address, socklen_t(address.pointee.sa_len), &name, socklen_t(name.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
            return String(cString: name)
        }
        return nil
    }
    func stream(_ song: Song) -> PCStream? {
        guard let (link, token) = credentials() else { return nil }
        if status != .online { wake() }
        let stream = PCStream(link: link, token: token, song: song) { [weak self] in Task { @MainActor in self?.wake() } }
        activeStream = stream
        return stream
    }
    /// Lyrics and cover for a song that is played without being downloaded.
    func prepare(_ song: Song) {
        Task {
            await loadCover(song.id)
            guard let library, let client = currentClient(), !library.state.localIds.contains(song.id),
                  library.state.lyrics[song.id]?.revision != song.lyricsRevision else { return }
            if let payload: LyricPayload = try? await client.json("lyrics/" + song.id) { library.cacheLyrics(song.id, payload: payload) }
        }
    }
    func loadCover(_ id: String) async {
        guard status == .online, let library, !loadingCovers.contains(id), !unavailableCovers.contains(id), let client = currentClient() else { return }
        let playlist = id.hasPrefix("playlist:")
        let revision = playlist
            ? (library.state.playlists + library.state.localPlaylists).first { "playlist:" + $0.id == id }?.coverRevision
            : library.state.songs.first { $0.id == id }?.coverRevision
        guard let revision, library.state.coverRevisions[id] != revision else { return }
        loadingCovers.insert(id); defer { loadingCovers.remove(id) }
        let path: String = playlist ? "playlist-cover/" + String(id.dropFirst("playlist:".count)) : "cover/" + id
        do { try await library.storeCoverAsync(id, data: try await client.image(path), revision: revision) }
        catch is AppError { unavailableCovers.insert(id) }
        catch {}
    }
}

/// Feeds AVPlayer with byte ranges from the PC. AVPlayer cannot send the credential or
/// verify the pinned certificate by itself, so every request goes through this session.
final class PCStream: NSObject, AVAssetResourceLoaderDelegate, URLSessionDataDelegate, @unchecked Sendable {
    private final class Transfer {
        let request: AVAssetResourceLoadingRequest
        var offset: Int64
        let end: Int64? // Last byte, inclusive. Nil means until the end of the file.
        var attempts = 0
        var task: URLSessionDataTask?
        init(_ request: AVAssetResourceLoadingRequest) {
            self.request = request
            guard let data = request.dataRequest else { offset = 0; end = 1; return }
            offset = data.requestedOffset
            end = data.requestsAllDataToEndOfResource ? nil : data.requestedOffset + Int64(max(1, data.requestedLength)) - 1
        }
    }
    let item: AVPlayerItem
    // All mutable state below is confined to this queue.
    private let queue: DispatchQueue
    private var link: Link
    private let token: String
    private let songId: String
    private let type: String
    private let interrupted: () -> Void
    private var etag: String?
    private var total: Int64?
    private var closed = false
    private var refusal: String?
    /// Why the PC refused the song. Nil when the network failed and it is worth waiting.
    var refused: String? { queue.sync { refusal } }
    private var transfers: [Transfer] = []
    private var session: URLSession?

    @MainActor init(link: Link, token: String, song: Song, interrupted: @escaping () -> Void) {
        self.link = link; self.token = token; songId = song.id; self.interrupted = interrupted
        type = song.format.uppercased() == "MP3" ? "public.mp3" : "org.xiph.flac"
        queue = DispatchQueue(label: "com.eaysix.glassmusic.stream")
        // A private scheme makes AVPlayer ask the delegate instead of opening a connection.
        var components = URLComponents()
        components.scheme = "glasspc"; components.host = "track"
        components.path = "/" + song.id + "." + song.format.lowercased()
        let asset = AVURLAsset(url: components.url ?? URL(string: "glasspc://track/song")!, options: [AVURLAssetPreferPreciseDurationAndTimingKey: false])
        item = AVPlayerItem(asset: asset)
        item.preferredForwardBufferDuration = 90
        super.init()
        let config = URLSessionConfiguration.ephemeral
        config.allowsCellularAccess = false
        config.allowsExpensiveNetworkAccess = false
        config.allowsConstrainedNetworkAccess = false
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 6 * 3600
        config.urlCache = nil
        config.httpCookieStorage = nil
        let operations = OperationQueue()
        operations.maxConcurrentOperationCount = 1; operations.underlyingQueue = queue
        session = URLSession(configuration: config, delegate: self, delegateQueue: operations)
        asset.resourceLoader.setDelegate(self, queue: queue)
    }
    /// Must be called when the song is replaced: URLSession retains its delegate.
    func close() {
        queue.async {
            self.closed = true
            self.transfers.removeAll()
            self.session?.invalidateAndCancel(); self.session = nil
        }
    }
    func move(to host: String) { queue.async { self.link.host = host } }

    func resourceLoader(_ resourceLoader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource loadingRequest: AVAssetResourceLoadingRequest) -> Bool {
        guard !closed else { return false }
        let transfer = Transfer(loadingRequest)
        transfers.append(transfer); begin(transfer)
        return true
    }
    func resourceLoader(_ resourceLoader: AVAssetResourceLoader, didCancel loadingRequest: AVAssetResourceLoadingRequest) {
        guard let index = transfers.firstIndex(where: { $0.request === loadingRequest }) else { return }
        let transfer = transfers.remove(at: index)
        transfer.task?.cancel()
    }
    private func begin(_ transfer: Transfer) {
        guard !closed, let session else { return }
        if let total, transfer.offset >= total { finish(transfer, error: nil); return }
        var request = URLRequest(url: link.baseURL.appendingPathComponent("v1/file/" + songId))
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        var end = transfer.end
        if let last = end, let total { end = min(last, total - 1) }
        request.setValue("bytes=\(transfer.offset)-" + (end.map { String($0) } ?? ""), forHTTPHeaderField: "Range")
        // Never mix bytes of two versions if the file is edited on the PC mid-song.
        if let etag { request.setValue(etag, forHTTPHeaderField: "If-Match") }
        let task = session.dataTask(with: request)
        transfer.task = task; task.resume()
    }
    private func finish(_ transfer: Transfer, error: Error?) {
        transfers.removeAll { $0 === transfer }
        guard !transfer.request.isCancelled, !transfer.request.isFinished else { return }
        if let error { transfer.request.finishLoading(with: error) } else { transfer.request.finishLoading() }
    }
    private func transfer(for task: URLSessionTask) -> Transfer? { transfers.first { $0.task === task } }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge, completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust,
              let certificates = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let leaf = certificates.first,
              digest(SecCertificateCopyData(leaf) as Data) == link.fingerprint.lowercased() else { completionHandler(.cancelAuthenticationChallenge, nil); return }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) { completionHandler(nil) }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        guard let transfer = transfer(for: dataTask) else { completionHandler(.cancel); return }
        guard let http = response as? HTTPURLResponse, http.statusCode == 206,
              let size = http.value(forHTTPHeaderField: "Content-Range")?.split(separator: "/").last.flatMap({ Int64($0) }) else {
            let text: String
            switch (response as? HTTPURLResponse)?.statusCode ?? 0 {
            case 401: text = "La PC ya no reconoce este iPhone. Vincúlalo otra vez desde Sincronizar."
            case 404: text = "Esta canción ya no está disponible en tu PC."
            case 412: text = "La canción cambió en tu PC. Vuelve a reproducirla."
            default: text = "Tu PC no pudo enviar esta canción."
            }
            refusal = text
            finish(transfer, error: AppError.message(text))
            completionHandler(.cancel); return
        }
        total = size; etag = http.value(forHTTPHeaderField: "ETag") ?? etag
        if let information = transfer.request.contentInformationRequest {
            information.contentType = type
            information.contentLength = size
            information.isByteRangeAccessSupported = true
        }
        completionHandler(.allow)
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard let transfer = transfer(for: dataTask) else { return }
        transfer.request.dataRequest?.respond(with: data)
        transfer.offset += Int64(data.count); transfer.attempts = 0
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard !closed, let transfer = transfer(for: task) else { return }
        let last = min(transfer.end ?? .max, (total ?? .max) - 1)
        if error == nil, transfer.offset > last { finish(transfer, error: nil); return }
        guard transfer.attempts < 8 else {
            finish(transfer, error: AppError.message("Se perdió la conexión con tu PC. La canción seguirá cuando vuelva a responder.")); return
        }
        // Wi-Fi can drop for a moment: continue from the exact byte already delivered.
        transfer.attempts += 1; transfer.task = nil
        interrupted()
        queue.asyncAfter(deadline: .now() + .seconds(min(transfer.attempts, 4))) { [weak self, weak transfer] in
            guard let self, let transfer, self.transfers.contains(where: { $0 === transfer }) else { return }
            self.begin(transfer)
        }
    }
}
