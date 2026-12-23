import Foundation
import AVFoundation
import UIKit

@MainActor final class Library: ObservableObject {
    @Published private(set) var state: LibraryState
    @Published var message: String?
    let listening: ListeningStore
    let database: SnapshotDatabase
    private var metadataBatch = false
    private var receivedLyrics: [String: LyricPayload] = [:]
    private var receivedCovers: [String: String] = [:]
    func beginMetadataBatch() { metadataBatch = true }
    func flushMetadataBatch() {
        let edited = Set(state.pending.filter { $0.kind == "lyrics" }.compactMap(\.id))
        var next = state
        for (id, payload) in receivedLyrics where !edited.contains(id) { next.lyrics[id] = payload }
        next.coverRevisions.merge(receivedCovers) { _, new in new }
        if !receivedLyrics.isEmpty || !receivedCovers.isEmpty { state = next; persist() }
        receivedLyrics.removeAll(); receivedCovers.removeAll()
    }
    func endMetadataBatch() { flushMetadataBatch(); metadataBatch = false }
    private let imageCache = NSCache<NSString, UIImage>()
    var catalogChanged: (() -> Void)?
    var linkChanged: (() -> Void)?
    var connection: PCConnection?
    /// Lets covers load as soon as the PC answers.
    @Published var online = false
    init(database: SnapshotDatabase) throws { self.database = database; listening = ListeningStore(root: database.root); state = try database.load() }
    func songOrder(for source: String) -> SongOrder {
        SongOrder(rawValue: state.songOrders?[source] ?? "") ?? .oldest
    }
    func setSongOrder(_ order: SongOrder, for source: String) {
        if state.songOrders == nil { state.songOrders = [:] }
        state.songOrders?[source] = order.rawValue
        persist()
    }
    func persist() {
        database.save(state) { [weak self] error in if let error { Task { @MainActor in self?.message = error.localizedDescription } } }
    }
    func file(_ id: String) -> URL? {
        guard let entry = state.files[id] else { return nil }
        let url = database.root.appendingPathComponent(entry.relativePath).standardizedFileURL
        guard url.path.hasPrefix(database.root.path + "/"), FileManager.default.fileExists(atPath: url.path) else { return nil }
        return url
    }
    func playbackDuration(_ song: Song) -> Double {
        let value = state.files[song.id]?.duration ?? song.duration
        return value.isFinite && value > 0 ? value : 0
    }
    func recordPlaybackDuration(_ id: String, seconds: Double, file: URL, revision: String) {
        guard seconds.isFinite, seconds > 0, self.file(id) == file,
              var entry = state.files[id], entry.revision == revision,
              entry.duration.map({ abs($0 - seconds) > 0.001 }) ?? true else { return }
        entry.duration = seconds; state.files[id] = entry; persist()
    }
    var phoneAppearance: PhoneAppearance { state.phoneAppearance ?? PhoneAppearance(accent: state.accent, useComputerAccent: true) }
    var effectiveAccent: String { phoneAppearance.useComputerAccent ? state.accent : phoneAppearance.accent }
    var displayName: String {
        let name = phoneAppearance.profileName.trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty ? state.name : name
    }
    func updateAppearance(_ value: PhoneAppearance, save: Bool = true) {
        state.phoneAppearance = value.sanitized()
        if save { persist() }
    }
    func resetAppearance() {
        var value = PhoneAppearance()
        value.profileName = phoneAppearance.profileName; value.hasAvatar = phoneAppearance.hasAvatar
        updateAppearance(value)
    }
    var avatar: UIImage? { phoneAppearance.hasAvatar ? cachedImage("profile-avatar", url: database.root.appendingPathComponent("avatar.jpg")) : nil }
    func setAvatar(_ data: Data?) throws {
        let url = database.root.appendingPathComponent("avatar.jpg")
        var appearance = phoneAppearance
        if let data {
            guard data.count <= 30 * 1024 * 1024, let image = UIImage(data: data), let jpeg = PhoneImages.thumbnail(image, maxSide: 256, square: true).jpegData(compressionQuality: 0.88) else { throw AppError.message("No se pudo leer esta foto. Elige otra imagen de menos de 30 MB.") }
            try jpeg.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication]); appearance.hasAvatar = true
        } else { if FileManager.default.fileExists(atPath: url.path) { try FileManager.default.removeItem(at: url) }; appearance.hasAvatar = false }
        imageCache.removeObject(forKey: "profile-avatar")
        updateAppearance(appearance)
    }
    private func cachedImage(_ key: String, url: URL) -> UIImage? {
        if let cached = imageCache.object(forKey: key as NSString) { return cached }
        guard let image = UIImage(contentsOfFile: url.path) else { return nil }
        let thumbnail = PhoneImages.thumbnail(image, maxSide: 512)
        imageCache.countLimit = 80; imageCache.totalCostLimit = 24 * 1024 * 1024
        imageCache.setObject(thumbnail, forKey: key as NSString, cost: Int(thumbnail.size.width * thumbnail.size.height * 4))
        return thumbnail
    }
    func cover(_ id: String) -> UIImage? { cachedImage(id, url: database.coverURL(id)) }
    func isDownloaded(_ id: String) -> Bool { state.files[id] != nil }
    /// Available in the linked PC even if it has never been downloaded.
    func isStreamable(_ song: Song) -> Bool { connection != nil && state.link != nil && song.fileRevision != nil && !state.localIds.contains(song.id) }
    func isPlayable(_ song: Song) -> Bool { isDownloaded(song.id) || isStreamable(song) }
    func song(_ id: String) -> Song? { state.songs.first { $0.id == id } }
    var playable: [Song] { state.songs.filter { isPlayable($0) } }
    var downloaded: [Song] { state.songs.filter { isDownloaded($0.id) } }
    func setLink(_ link: Link) throws {
        if let current = state.link, current.serverId != link.serverId {
            throw AppError.message("Desvincula la PC anterior antes de conectar otra. Tus descargas se conservarán.")
        }
        let moved = state.link?.deviceId == link.deviceId
        state.link = link; persist()
        if !moved { linkChanged?() }
    }
    func unlink() {
        if let link = state.link { DeviceKeychain.remove(link.serverId) }
        state.localIds.formUnion(state.songs.filter { file($0.id) != nil }.map(\.id))
        state.link = nil; state.pending.removeAll(); state.conflicts.removeAll(); state.playlistConflicts = nil; state.resumes.removeAll(); persist()
        linkChanged?(); catalogChanged?()
    }
    func merge(_ manifest: Manifest) throws {
        guard manifest.protocolVersion == 1, manifest.serverId == state.link?.serverId else { throw AppError.message("La PC y el iPhone no usan el mismo protocolo.") }
        let remoteIds = Set(manifest.tracks.map(\.id))
        state.localIds.subtract(remoteIds)
        let local = state.songs.filter { state.localIds.contains($0.id) || (!remoteIds.contains($0.id) && file($0.id) != nil) }
        state.localIds.formUnion(local.map(\.id))
        state.songs = manifest.tracks + local.filter { !remoteIds.contains($0.id) }
        for pending in state.pending where pending.kind == "favorite" {
            if let index = state.songs.firstIndex(where: { $0.id == pending.id }), let value = pending.value { state.songs[index].favorite = value }
        }
        let remoteDeleted = Set(manifest.deletedPlaylists ?? [])
        state.pending.removeAll { $0.kind == "playlist" && remoteDeleted.contains($0.id ?? "") }
        for id in remoteDeleted { state.playlistConflicts?.removeValue(forKey: id) }
        let deleted = remoteDeleted.union(Set(state.pending.filter { $0.kind == "playlist" && $0.deleted == true }.compactMap(\.id)))
        let editing = Set(state.pending.filter { $0.kind == "playlist" && $0.deleted != true }.compactMap(\.id))
        // Keep phone-authored lists editable after their first successful upload.
        state.localPlaylists = state.localPlaylists.compactMap { local in
            if deleted.contains(local.id) { return nil }
            if editing.contains(local.id) || local.revision == "local" { return local }
            return manifest.playlists.first { $0.id == local.id }
        }
        let localListIds = Set(state.localPlaylists.map(\.id))
        state.playlists = manifest.playlists.filter { !localListIds.contains($0.id) && !deleted.contains($0.id) }
        if let entries = manifest.listening { listening.merge(entries) }
        state.name = manifest.libraryName; state.accent = manifest.accent; state.resumes = manifest.resumes
        persist(); catalogChanged?()
    }
    func cacheLyrics(_ id: String, payload: LyricPayload) {
        guard !state.pending.contains(where: { $0.kind == "lyrics" && $0.id == id }) else { return }
        if metadataBatch { receivedLyrics[id] = payload } else { state.lyrics[id] = payload; persist() }
    }
    func editLyrics(_ id: String, text: String) {
        guard text.utf8.count <= 1024 * 1024 else { message = "La letra supera 1 MB."; return }
        let base = state.pending.first(where: { $0.kind == "lyrics" && $0.id == id })?.baseRevision ?? state.lyrics[id]?.revision ?? state.songs.first(where: { $0.id == id })?.lyricsRevision ?? digest(Data())
        state.lyrics[id] = LyricPayload(text: text, revision: base)
        if !state.localIds.contains(id), state.link != nil {
            state.pending.removeAll { $0.kind == "lyrics" && $0.id == id }
            state.pending.append(PendingChange(id: id, kind: "lyrics", baseRevision: base, text: text))
        }
        persist()
    }
    func favorite(_ id: String) {
        guard let index = state.songs.firstIndex(where: { $0.id == id }) else { return }
        state.songs[index].favorite.toggle()
        if !state.localIds.contains(id), state.link != nil {
            state.pending.removeAll { $0.kind == "favorite" && $0.id == id }
            state.pending.append(PendingChange(id: id, kind: "favorite", value: state.songs[index].favorite))
        }
        persist()
    }
    func acknowledge(_ change: PendingChange) {
        state.pending.removeAll { $0.operationId == change.operationId }
        if change.kind == "playlist", change.deleted != true, let id = change.id, let name = change.name, let ids = change.trackIds {
            let bytes = try? JSONSerialization.data(withJSONObject: ["name": name, "trackIds": ids], options: [.sortedKeys, .withoutEscapingSlashes])
            let revision = digest(bytes ?? Data())
            if let i = state.localPlaylists.firstIndex(where: { $0.id == id }) { state.localPlaylists[i].revision = revision }
            for i in state.pending.indices where state.pending[i].kind == "playlist" && state.pending[i].id == id { state.pending[i].baseRevision = revision }
        }
        if change.kind == "lyrics", let id = change.id, let text = change.text {
            let revision = digest(Data(text.utf8))
            if let next = state.pending.firstIndex(where: { $0.kind == "lyrics" && $0.id == id }) {
                // A newer edit can be created while the network request is in flight.
                // Keep it and advance its base to the version just accepted by the PC.
                state.pending[next].baseRevision = revision
                if let current = state.lyrics[id] { state.lyrics[id] = LyricPayload(text: current.text, revision: revision) }
            } else { state.lyrics[id] = LyricPayload(text: text, revision: revision) }
        }
        persist()
    }
    func conflict(_ change: PendingChange, remote: LyricPayload) {
        state.conflicts.removeAll { $0.id == change.id }; state.conflicts.append(SyncConflict(id: change.id ?? change.operationId, change: state.pending.first(where: { $0.kind == "lyrics" && $0.id == change.id }) ?? change, remote: remote)); persist()
    }
    func resolve(_ conflict: SyncConflict, keepMine: Bool) {
        state.conflicts.removeAll { $0.id == conflict.id }
        state.pending.removeAll { $0.operationId == conflict.change.operationId }
        if keepMine {
            var change = conflict.change; change.baseRevision = conflict.remote.revision; state.pending.append(change)
        } else { state.lyrics[conflict.id] = conflict.remote }
        persist()
    }
    func install(_ url: URL, song: Song) throws {
        let count = try FileManager.default.attributesOfItem(atPath: url.path)[.size] as? NSNumber
        guard let expected = song.fileSize, count?.int64Value == expected else { throw AppError.message("La descarga quedó incompleta. Vuelve a sincronizar.") }
        let destination = database.mediaURL(song.id, format: song.format)
        if FileManager.default.fileExists(atPath: destination.path) { _ = try FileManager.default.replaceItemAt(destination, withItemAt: url) }
        else { try FileManager.default.moveItem(at: url, to: destination) }
        state.files[song.id] = OfflineFile(relativePath: "Audio/" + destination.lastPathComponent, revision: song.fileRevision ?? "")
        persist(); catalogChanged?()
    }
    @discardableResult func createLocalPlaylist(name: String, ids: [String]) -> String? {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return nil }
        let id = "local-" + UUID().uuidString.lowercased()
        var seen: Set<String> = []
        state.localPlaylists.append(Playlist(id: id, name: String(name.prefix(100)), trackIds: ids.filter { seen.insert($0).inserted }, revision: "local"))
        queuePlaylist(id); persist(); catalogChanged?(); return id
    }
    func updateLocalPlaylist(_ id: String, name: String, ids: [String]) {
        guard let index = state.localPlaylists.firstIndex(where: { $0.id == id }), !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        var seen: Set<String> = []
        state.localPlaylists[index].name = String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(100))
        state.localPlaylists[index].trackIds = ids.filter { seen.insert($0).inserted }
        queuePlaylist(id)
        persist(); catalogChanged?()
    }
    func playlistConflict(_ remote: Playlist) {
        if state.playlistConflicts == nil { state.playlistConflicts = [:] }
        state.playlistConflicts?[remote.id] = remote; persist()
    }
    func resolvePlaylist(_ remote: Playlist, keepMine: Bool) {
        state.playlistConflicts?.removeValue(forKey: remote.id)
        if keepMine {
            for i in state.pending.indices where state.pending[i].kind == "playlist" && state.pending[i].id == remote.id { state.pending[i].baseRevision = remote.revision }
        } else {
            state.pending.removeAll { $0.kind == "playlist" && $0.id == remote.id }
            if let index = state.localPlaylists.firstIndex(where: { $0.id == remote.id }) { state.localPlaylists[index] = remote }
            else if let index = state.playlists.firstIndex(where: { $0.id == remote.id }) { state.playlists[index] = remote }
        }
        persist(); catalogChanged?()
    }
    func queuePlaylist(_ id: String, cover: Data? = nil) {
        guard let playlist = state.localPlaylists.first(where: { $0.id == id }) else { return }
        let previous = state.pending.first { $0.kind == "playlist" && $0.id == id }
        state.pending.removeAll { $0.kind == "playlist" && $0.id == id }
        state.pending.append(PendingChange(id: id, kind: "playlist", baseRevision: previous?.baseRevision ?? (playlist.revision == "local" ? nil : playlist.revision), name: playlist.name, trackIds: playlist.trackIds, deleted: false, cover: cover?.base64EncodedString() ?? previous?.cover))
    }
    func deletePlaylist(_ id: String) {
        guard let playlist = (state.localPlaylists + state.playlists).first(where: { $0.id == id }) else { return }
        state.localPlaylists.removeAll { $0.id == id }; state.playlists.removeAll { $0.id == id }
        state.pending.removeAll { $0.kind == "playlist" && $0.id == id }
        state.playlistConflicts?.removeValue(forKey: id)
        // Keep a tombstone even for a creation still in flight. Retrying deletion is idempotent.
        state.pending.append(PendingChange(id: id, kind: "playlist", baseRevision: playlist.revision, name: playlist.name, trackIds: [], deleted: true))
        persist(); catalogChanged?()
    }
    func removeDownload(_ id: String) {
        do { if let file = file(id) { try FileManager.default.removeItem(at: file) }; state.files.removeValue(forKey: id); persist(); catalogChanged?() }
        catch { message = error.localizedDescription }
    }
    func storeCover(_ id: String, data: Data, revision: String) throws {
        guard let image = UIImage(data: data), let jpeg = PhoneImages.thumbnail(image, maxSide: 512).jpegData(compressionQuality: 0.9) else { return }
        try jpeg.write(to: database.coverURL(id), options: .atomic)
        imageCache.removeObject(forKey: id as NSString)
        state.coverRevisions[id] = revision; persist()
    }
    func storeCoverAsync(_ id: String, data: Data, revision: String) async throws {
        let url = database.coverURL(id)
        let stored = try await Task.detached(priority: .utility) {
            guard let image = UIImage(data: data), let jpeg = PhoneImages.thumbnail(image, maxSide: 512).jpegData(compressionQuality: 0.9) else { return false }
            try jpeg.write(to: url, options: .atomic); return true
        }.value
        guard stored else { return }
        imageCache.removeObject(forKey: id as NSString)
        if metadataBatch { receivedCovers[id] = revision } else { state.coverRevisions[id] = revision; persist() }
    }
    func remember(_ id: String?, position: Double, queue: PhoneQueue? = nil) { state.currentId = id; state.position = max(0, position.isFinite ? position : 0); if let queue { state.queue = queue }; persist() }
    func finishSync() { state.lastSync = Date(); persist() }
    @discardableResult func importFiles(_ urls: [URL], into playlistID: String? = nil) async -> [String] {
        if let playlistID, !(state.localPlaylists + state.playlists).contains(where: { $0.id == playlistID }) {
            message = "La playlist ya no existe. No se importaron archivos."; return []
        }
        var imported: [String] = []
        for url in urls {
            let access = url.startAccessingSecurityScopedResource(); defer { if access { url.stopAccessingSecurityScopedResource() } }
            do {
                let format = url.pathExtension.uppercased()
                guard ["FLAC", "MP3"].contains(format) else { throw AppError.message("Elige un archivo FLAC o MP3.") }
                let id = "local-" + UUID().uuidString.lowercased()
                let destination = database.mediaURL(id, format: format)
                try await Task.detached { try FileManager.default.copyItem(at: url, to: destination) }.value
                let asset = AVURLAsset(url: destination, options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])
                guard try await asset.load(.isPlayable) else { try? FileManager.default.removeItem(at: destination); throw AppError.message("iOS no pudo reproducir este archivo.") }
                let metadata = try await asset.load(.commonMetadata)
                func string(_ key: AVMetadataIdentifier) async -> String? {
                    guard let item = AVMetadataItem.metadataItems(from: metadata, filteredByIdentifier: key).first else { return nil }
                    return try? await item.load(.stringValue)
                }
                let duration = try await asset.load(.duration).seconds
                let title = await string(.commonIdentifierTitle) ?? url.deletingPathExtension().lastPathComponent
                let artist = await string(.commonIdentifierArtist) ?? "Artista desconocido"
                let album = await string(.commonIdentifierAlbumName) ?? "Sin álbum"
                let song = Song(id: id, title: title, artist: artist, album: album, duration: duration.isFinite ? duration : 0, format: format, modifiedAt: Date().timeIntervalSince1970 * 1000, lyricsRevision: digest(Data()))
                state.songs.append(song); state.localIds.insert(id)
                state.files[id] = OfflineFile(relativePath: "Audio/" + destination.lastPathComponent, revision: "local", duration: duration.isFinite && duration > 0 ? duration : nil)
                imported.append(id)
                if let item = AVMetadataItem.metadataItems(from: metadata, filteredByIdentifier: .commonIdentifierArtwork).first,
                   let bytes = try? await item.load(.dataValue), let image = UIImage(data: bytes) {
                    let preview = PhoneImages.thumbnail(image, maxSide: 512)
                    if let data = preview.jpegData(compressionQuality: 0.85) { try data.write(to: database.coverURL(id), options: .atomic) }
                }
                persist(); catalogChanged?()
            } catch { message = error.localizedDescription }
        }
        if let playlistID, !imported.isEmpty {
            // A remote list becomes editable locally with the same ID/revision.
            if let index = state.playlists.firstIndex(where: { $0.id == playlistID }) {
                state.localPlaylists.append(state.playlists.remove(at: index))
            }
            if let index = state.localPlaylists.firstIndex(where: { $0.id == playlistID }) {
                var seen = Set(state.localPlaylists[index].trackIds)
                state.localPlaylists[index].trackIds += imported.filter { seen.insert($0).inserted }
                queuePlaylist(playlistID); persist(); catalogChanged?()
            } else { message = "La playlist se eliminó durante la importación. Los archivos se conservaron en tu biblioteca." }
        }
        return imported
    }
}
