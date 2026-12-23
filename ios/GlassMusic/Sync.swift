import Foundation
import UIKit

@MainActor final class SyncManager: ObservableObject {
    @Published private(set) var busy = false
    @Published private(set) var detail = "Lista para conectar con tu PC"
    @Published private(set) var progress: Double = 0
    private let library: Library
    private let player: MusicPlayer
    private var work: Task<Void, Never>?
    init(library: Library, player: MusicPlayer) { self.library = library; self.player = player }
    func pair(_ raw: String) async throws {
        guard !busy else { throw AppError.message("Espera a que termine la transferencia.") }
        let code = try PairingCode.parse(raw)
        if let old = library.state.link, old.serverId != code.serverId { throw AppError.message("Desvincula primero tu PC anterior. Se conservarán las descargas.") }
        busy = true; detail = "Vinculando con tu PC…"; defer { busy = false }
        let link = try await LANClient.pair(code, name: UIDevice.current.name)
        try library.setLink(link); detail = "PC vinculada. Ya puedes sincronizar."
    }
    func sync() { begin(download: []) }
    /// Same exchange as the button, without interrupting the user if the PC goes away.
    func automatic() { guard library.state.link != nil else { return }; begin(download: [], quiet: true) }
    func download(_ ids: [String]) { begin(download: ids) }
    func cancel() { work?.cancel(); detail = "Cancelando…" }
    private func begin(download ids: [String], quiet: Bool = false) {
        guard !busy else { return }
        busy = true; progress = 0
        work = Task { [weak self] in
            guard let self else { return }
            defer { self.busy = false; self.work = nil }
            do {
                guard let link = self.library.state.link else { throw AppError.message("Vincula primero tu PC desde Sincronizar.") }
                let client = LANClient(link: link, token: try DeviceKeychain.read(link.serverId))
                self.detail = "Enviando cambios pendientes…"
                let initial: Manifest = try await client.json("manifest")
                let capabilities = Set(initial.capabilities ?? [])
                let supportsPlaylists = capabilities.contains("shared-playlists-v1")
                let supportsListening = capabilities.contains("shared-listening-v1")
                let conflicts = Set(self.library.state.conflicts.map(\.id)).union(Set(self.library.state.playlistConflicts?.keys.map { $0 } ?? []))
                for playlist in self.library.state.localPlaylists where playlist.revision == "local" && !self.library.state.pending.contains(where: { $0.kind == "playlist" && $0.id == playlist.id }) { self.library.queuePlaylist(playlist.id) }
                self.library.persist()
                let pending = self.library.state.pending.filter { !conflicts.contains($0.id ?? "") && ($0.kind != "playlist" || supportsPlaylists) }
                var outgoing = pending
                if supportsListening { self.library.listening.flush(); outgoing += self.library.listening.outgoing }
                if let song = self.player.current, !self.library.state.localIds.contains(song.id) {
                    outgoing.append(PendingChange(id: nil, kind: "resume", trackId: song.id, position: self.player.position))
                }
                // Bound both operation count and UTF-8 JSON size; large offline libraries
                // must not exceed the PC's five-megabyte request limit.
                while !outgoing.isEmpty {
                    try Task.checkCancellation()
                    let remaining = outgoing
                    let coverURLs = Dictionary(uniqueKeysWithValues: remaining.filter { $0.kind == "playlist" && $0.deleted != true }.compactMap { change in change.id.map { ($0, self.library.database.coverURL("playlist:" + $0)) } })
                    let prepared = try await Task.detached(priority: .utility) { () -> ([PendingChange], Data) in
                        var batch: [PendingChange] = [], size = 0
                        for value in remaining.prefix(50) {
                            var change = value
                            if change.kind == "playlist", change.deleted != true, change.cover == nil, let id = change.id, let url = coverURLs[id], let bytes = try? Data(contentsOf: url), bytes.count <= 1024 * 1024 { change.cover = bytes.base64EncodedString() }
                            let count = try JSONEncoder().encode(change).count
                            if !batch.isEmpty && size + count > 3_000_000 { break }
                            batch.append(change); size += count
                        }
                        return (batch, try JSONEncoder().encode(ChangeEnvelope(changes: batch)))
                    }.value
                    let batch = prepared.0
                    outgoing.removeFirst(batch.count)
                    let results: [ChangeResult] = try await client.json("changes", body: prepared.1)
                    for result in results where batch.indices.contains(result.index) {
                        let change = batch[result.index]
                        if result.applied { self.library.acknowledge(change) }
                        else if let remote = result.remotePlaylist { self.library.playlistConflict(remote) }
                        else if let conflict = result.conflict { self.library.conflict(change, remote: conflict) }
                        else if let error = result.error, !quiet { self.library.message = "Un cambio sigue pendiente: " + error }
                    }
                }
                try Task.checkCancellation()
                self.detail = "Leyendo tu biblioteca de la PC…"
                let manifest: Manifest = try await client.json("manifest")
                try self.library.merge(manifest)
                var downloadIds = Set(ids)
                for song in manifest.tracks where self.library.isDownloaded(song.id) && self.library.state.files[song.id]?.revision != song.fileRevision { downloadIds.insert(song.id) }
                let selected = manifest.tracks.filter { downloadIds.contains($0.id) }
                for (index, song) in selected.enumerated() {
                    try Task.checkCancellation()
                    guard song.fileRevision != nil else { self.library.message = "\(song.title) no está disponible en la PC."; continue }
                    if self.library.state.files[song.id]?.revision != song.fileRevision || self.library.file(song.id) == nil {
                        self.detail = "Descargando \(index + 1)/\(selected.count): \(song.title)"
                        let temporary = try await client.audio(song, resumeFile: self.library.database.resumeURL(song.id))
                        do { try self.library.install(temporary, song: song) } catch { try? FileManager.default.removeItem(at: temporary); throw error }
                    }
                    self.progress = Double(index + 1) / Double(max(1, selected.count))
                }
                self.library.beginMetadataBatch()
                defer { self.library.endMetadataBatch() }
                let cachedIds = Set(self.library.downloaded.map(\.id))
                let needed = manifest.tracks.filter { cachedIds.contains($0.id) || downloadIds.contains($0.id) }
                for (index, song) in needed.enumerated() {
                    try Task.checkCancellation()
                    self.detail = "Actualizando letras y portadas \(index + 1)/\(needed.count)…"
                    if self.library.state.lyrics[song.id]?.revision != song.lyricsRevision,
                       !self.library.state.pending.contains(where: { $0.kind == "lyrics" && $0.id == song.id }) {
                        let payload: LyricPayload = try await client.json("lyrics/" + song.id)
                        self.library.cacheLyrics(song.id, payload: payload)
                    }
                    if let revision = song.coverRevision, self.library.state.coverRevisions[song.id] != revision {
                        let image = try await client.image("cover/" + song.id)
                        try await self.library.storeCoverAsync(song.id, data: image, revision: revision)
                    }
                    if index % 16 == 15 { self.library.flushMetadataBatch(); await Task.yield() }
                }
                for playlist in manifest.playlists {
                    try Task.checkCancellation()
                    let id = "playlist:" + playlist.id
                    if let revision = playlist.coverRevision, self.library.state.coverRevisions[id] != revision {
                        let image = try await client.image("playlist-cover/" + playlist.id)
                        try await self.library.storeCoverAsync(id, data: image, revision: revision)
                    }
                }
                self.library.flushMetadataBatch()
                self.library.finishSync(); self.progress = 1
                if !quiet, !supportsPlaylists || !supportsListening { self.library.message = "Actualiza Glass Music en PC para sincronizar playlists del iPhone y sumar estadísticas. Tus cambios se conservan pendientes." }
                self.detail = self.library.state.conflicts.isEmpty && (self.library.state.playlistConflicts?.isEmpty ?? true) && self.library.state.pending.isEmpty ? "Todo al día." : "Quedan cambios pendientes. Revisa los avisos o los conflictos antes de volver a sincronizar."
            } catch {
                if Task.isCancelled { self.detail = "Transferencia pausada. Puedes volver a intentarlo." }
                else { self.detail = "No se pudo sincronizar."; if !quiet { self.library.message = error.localizedDescription + "\nComprueba que ambos equipos estén en la misma red y Glass Music esté abierto en la PC." } }
            }
        }
    }
}
