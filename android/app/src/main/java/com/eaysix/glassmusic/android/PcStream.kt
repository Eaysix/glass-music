package com.eaysix.glassmusic.android

import android.content.Context
import android.net.ConnectivityManager
import android.net.Uri
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSourceException
import androidx.media3.datasource.DataSpec
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import org.json.JSONObject
import java.io.EOFException
import java.io.FileNotFoundException
import java.io.IOException
import java.io.InputStream
import java.net.Inet4Address
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.HttpsURLConnection

internal const val PC_SCHEME = "glasspc"
internal enum class PcStatus(val label: String) {
    UNLINKED("Sin PC vinculada"),
    CONNECTING("Buscando tu PC…"),
    ONLINE("Conectada · tu música suena sin descargarla"),
    OFFLINE("Tu PC no responde. Se reconectará sola."),
    REJECTED("La PC ya no reconoce este teléfono. Desvincúlala y vuelve a vincularla."),
}
internal enum class Ping { ONLINE, REJECTED, UNREACHABLE }
/** Addresses to try when the router gives the PC another one: only this phone's own /24. */
internal fun nearbyHosts(own: String, last: String): List<String> {
    if (!privateHost(own)) return emptyList()
    val prefix = own.substringBeforeLast('.')
    return (1..254).map { "$prefix.$it" }.filter { it != own && it != last }
}
/** Asks for one part of a song. Kept separate so the header can be tested. */
internal fun byteRange(position: Long, length: Long): String =
    if (length < 0) "bytes=$position-" else "bytes=$position-${position + length - 1}"

/**
 * Keeps the pairing usable without reconnecting by hand while the app is visible or playing:
 * checks the PC, finds it again if its address changed and syncs when it returns.
 */
internal class PcLink(private val context: Context, private val store: LibraryStore, private val vault: LinkVault, private val synchronize: () -> Unit) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mutable = MutableStateFlow(PcStatus.UNLINKED)
    val status = mutable.asStateFlow()
    private val holders = ConcurrentHashMap.newKeySet<String>()
    private val checking = AtomicBoolean(false)
    private val missingCovers = ConcurrentHashMap.newKeySet<String>()
    private val coverSlots = Semaphore(4)
    private var loop: Job? = null
    @Volatile private var credential: Pair<String, String>? = null
    private var lastSync = 0L
    private var nextScan = 0L
    private var scanDelay = 30_000L
    private var scannedAddress = ""

    /** "ui" while the app is on screen and "playback" while music is playing. */
    @Synchronized fun hold(owner: String) {
        // Player events call this constantly; only a new owner needs an immediate check.
        val added = holders.add(owner)
        if (loop?.isActive == true) { if (added) wake(); return }
        loop = scope.launch {
            store.awaitReady()
            while (isActive) {
                check()
                delay(if (status.value == PcStatus.ONLINE) 20_000 else 8_000)
            }
        }
    }
    @Synchronized fun release(owner: String) {
        holders.remove(owner)
        if (holders.isEmpty()) { loop?.cancel(); loop = null }
    }
    fun wake() { scope.launch { store.awaitReady(); check() } }
    fun linkChanged() {
        credential = null; missingCovers.clear(); nextScan = 0; scanDelay = 30_000; lastSync = 0
        mutable.value = if (stored() == null) PcStatus.UNLINKED else PcStatus.CONNECTING
        wake()
    }
    private fun stored(): JSONObject? = syncObject(store.state.value).optJSONObject("link")
    private fun token(link: JSONObject): String {
        val device = link.optString("deviceId")
        credential?.takeIf { it.first == device }?.let { return it.second }
        return vault.read().also { credential = device to it }
    }
    private fun client(link: JSONObject) = LanClient(context, link, token(link))
    fun client(): LanClient = client(stored() ?: throw FileNotFoundException("Vincula tu PC para escuchar esta canción."))

    private suspend fun check() {
        if (!checking.compareAndSet(false, true)) return
        try {
            val link = stored() ?: run { mutable.value = PcStatus.UNLINKED; return }
            val device = link.optString("deviceId")
            if (status.value == PcStatus.UNLINKED) mutable.value = PcStatus.CONNECTING
            val current = try { client(link) } catch (_: Exception) { mutable.value = PcStatus.REJECTED; return }
            var result = current.ping("playback" in holders)
            if (result == Ping.UNREACHABLE) relocate(link)?.let { host ->
                store.moveLink(device, host); result = Ping.ONLINE
            }
            // The user may have unlinked or paired again during the network request.
            if (stored()?.optString("deviceId") != device) return
            val before = mutable.value
            mutable.value = when (result) { Ping.ONLINE -> PcStatus.ONLINE; Ping.REJECTED -> PcStatus.REJECTED; Ping.UNREACHABLE -> PcStatus.OFFLINE }
            if (result == Ping.ONLINE) {
                scanDelay = 30_000; nextScan = 0
                if (before != PcStatus.ONLINE) store.state.value.queue.let { it.ids.getOrNull(it.index) }?.let(::prepare)
                val now = android.os.SystemClock.elapsedRealtime()
                if (before != PcStatus.ONLINE || now - lastSync > 600_000) { lastSync = now; synchronize() }
            }
        } finally { checking.set(false) }
    }
    private fun ownAddress(): String? {
        val manager = context.getSystemService(ConnectivityManager::class.java)
        val properties = manager.getLinkProperties(manager.activeNetwork ?: return null) ?: return null
        return properties.linkAddresses.firstNotNullOfOrNull { (it.address as? Inet4Address)?.hostAddress?.takeIf(::privateHost) }
    }
    /** The pinned certificate rejects any other computer before the credential is sent. */
    private suspend fun relocate(link: JSONObject): String? {
        val own = ownAddress() ?: return null
        val now = android.os.SystemClock.elapsedRealtime()
        if (own != scannedAddress) { scannedAddress = own; nextScan = 0; scanDelay = 30_000 }
        if (now < nextScan) return null
        nextScan = now + scanDelay; scanDelay = (scanDelay * 2).coerceAtMost(1_800_000)
        val token = token(link)
        val slots = Semaphore(32)
        val found = CompletableDeferred<String?>()
        return coroutineScope {
            val probes = nearbyHosts(own, link.getString("host")).map { host ->
                launch(Dispatchers.IO) {
                    slots.withPermit {
                        val candidate = JSONObject(link.toString()).put("host", host)
                        if (!found.isCompleted && LanClient(context, candidate, token).ping(false, 1500) == Ping.ONLINE) found.complete(host)
                    }
                }
            }
            val finished = launch { probes.joinAll(); found.complete(null) }
            val host = found.await()
            finished.cancel(); probes.forEach { it.cancel() }
            host
        }
    }
    /** Lyrics of a song that is played without being downloaded. */
    fun prepare(id: String) {
        scope.launch {
            val song = store.state.value.songs.firstOrNull { it.id == id } ?: return@launch
            if (!store.isStreamable(song) || song.lyricsRevision == song.remoteLyricsRevision) return@launch
            runCatching { store.cachePCLyrics(mapOf(id to JSONObject(client().json("lyrics/$id")))) }
        }
    }
    suspend fun cover(song: Song): Boolean = withContext(Dispatchers.IO) {
        if (status.value != PcStatus.ONLINE || !store.isStreamable(song) || song.id in missingCovers) return@withContext false
        coverSlots.withPermit {
            if (store.coverFile(song)?.isFile == true) return@withPermit true
            try { store.storePCCover(song.id, client().image(song.id)) }
            catch (_: IllegalStateException) { missingCovers += song.id; false } // The PC has no cover for it.
            catch (_: Exception) { false }
        }
    }
}

/** Reads a song from the PC with the pinned certificate; ExoPlayer resumes it by byte position. */
@OptIn(UnstableApi::class)
internal class PcDataSource(private val client: () -> LanClient, private val interrupted: () -> Unit) : BaseDataSource(true) {
    private var uri: Uri? = null
    private var connection: HttpsURLConnection? = null
    private var input: InputStream? = null
    private var remaining = C.LENGTH_UNSET.toLong()
    private var opened = false

    override fun open(dataSpec: DataSpec): Long {
        uri = dataSpec.uri
        transferInitializing(dataSpec)
        try {
            val id = dataSpec.uri.lastPathSegment ?: throw FileNotFoundException("Canción desconocida.")
            val c = client().media(id, byteRange(dataSpec.position, dataSpec.length))
            connection = c
            when (val code = c.responseCode) {
                206 -> Unit
                200 -> if (dataSpec.position != 0L) throw IOException("La PC no pudo continuar la canción.")
                // FileNotFoundException tells ExoPlayer that retrying is useless.
                401 -> throw FileNotFoundException("La PC ya no reconoce este teléfono. Vuelve a vincularla.")
                404 -> throw FileNotFoundException("Esta canción ya no está disponible en tu PC.")
                416 -> throw DataSourceException(PlaybackException.ERROR_CODE_IO_READ_POSITION_OUT_OF_RANGE)
                else -> throw IOException("La PC no pudo enviar la canción ($code).")
            }
            remaining = c.contentLengthLong.takeIf { it >= 0 } ?: dataSpec.length
            input = c.inputStream
        } catch (error: Exception) {
            closeQuietly()
            if (error !is FileNotFoundException && error !is DataSourceException) interrupted()
            throw error as? IOException ?: IOException(error.message, error)
        }
        opened = true
        transferStarted(dataSpec)
        return remaining
    }
    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (length == 0) return 0
        if (remaining == 0L) return C.RESULT_END_OF_INPUT
        val wanted = if (remaining < 0) length else minOf(remaining, length.toLong()).toInt()
        val count = try { input?.read(buffer, offset, wanted) ?: -1 } catch (error: IOException) { interrupted(); throw error }
        if (count < 0) {
            if (remaining > 0) { interrupted(); throw EOFException() }
            return C.RESULT_END_OF_INPUT
        }
        if (remaining > 0) remaining -= count
        bytesTransferred(count)
        return count
    }
    override fun getUri(): Uri? = uri
    private fun closeQuietly() {
        runCatching { input?.close() }; input = null
        runCatching { connection?.disconnect() }; connection = null
    }
    override fun close() {
        uri = null
        closeQuietly()
        if (opened) { opened = false; transferEnded() }
    }
    class Factory(private val link: PcLink) : DataSource.Factory {
        override fun createDataSource(): DataSource = PcDataSource(link::client, link::wake)
    }
}
