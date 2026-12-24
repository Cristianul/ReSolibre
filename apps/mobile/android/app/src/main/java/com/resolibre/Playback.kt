package com.resolibre

import android.app.PendingIntent
import android.content.Intent
import android.os.Handler
import android.os.Looper
import androidx.media3.common.*
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
class Playback : MediaSessionService() {
    companion object {
        internal var current: Playback? = null
            private set
    }

    private lateinit var player: ExoPlayer
    private lateinit var session: MediaSession
    private lateinit var remote: RemotePlayer
    private var remotePng: ByteArray? = null
    private var tone = Tone()
    private val analysis by lazy { Analysis(this, ::scheduleAnalysis) }
    private var trim = false
    private var mix = false
    private var overlap: Overlap? = null
    private var failedDeck = false
    private val main = Handler(Looper.getMainLooper())
    private val serviceWorker = Executors.newSingleThreadExecutor()
    private val catalog = Jellyfin()
    private var browsing = false

    private class PendingImport(val id: Long, val version: Int, val batch: MusicPage)

    private var importId = 0L
    private var pendingImport: PendingImport? = null
    @Volatile private var streams = emptyMap<Long, JellyfinAudio>()
    private val sources by lazy {
        androidx.media3.datasource.DefaultDataSource.Factory(this) {
            JellyfinSource { id -> streams[id] }
        }
    }
    private val scanner = Executors.newSingleThreadExecutor()
    private val prefs by lazy { getSharedPreferences("controls", MODE_PRIVATE) }
    private var tracks = listOf<Track>()
    private var inspected: Track? = null
    private var localCover = ""
    private var sentCover = ""
    private var converting = false
    private var coverId = 0L
    private var remoteCover = ""
    private var remoteImage = ""
    private var facts: JSONObject? = null
    private var inspecting = false
    private var version = 0
    private var revision = 1L
    private var message = ""
    private var scanning = false
    private var volume = 50
    private var fade = false
    private var online = false
    private var link = JSONObject()
    private var ticks = 0

    private val listener =
        object : Player.Listener {
            /** Reject controls still referencing the last track. */
            override fun onMediaItemTransition(mediaItem: MediaItem?, reason: Int) {
                cancelMix()
                failedDeck = false
                revision++
                adjustGain()
            }

            /** Do not relay media URLs or decoder diagnostics to peers. */
            override fun onPlayerError(error: PlaybackException) {
                android.util.Log.w("ReSolibre", "Player error code ${error.errorCode}")
                cancelMix()
                message = "Cannot play this track. Check access or choose another."
            }

            /** Silence the preview immediately when main playback pauses or loses focus. */
            override fun onIsPlayingChanged(isPlaying: Boolean) {
                if (!isPlaying) overlap?.pause()
            }

            /** Never continue an overlap against a new seek position. */
            override fun onPositionDiscontinuity(
                oldPosition: Player.PositionInfo,
                newPosition: Player.PositionInfo,
                reason: Int,
            ) {
                if (reason == Player.DISCONTINUITY_REASON_SEEK) cancelMix()
            }
        }

    /** Keep media ownership independent of the lifetime of the React component. */
    override fun onCreate() {
        super.onCreate()
        // Third-party playback diagnostics can include private provider URIs.
        androidx.media3.common.util.Log.setLogLevel(androidx.media3.common.util.Log.LOG_LEVEL_OFF)
        player =
            ExoPlayer.Builder(this, Renderers(this, tone))
                .setMediaSourceFactory(
                    androidx.media3.exoplayer.source.DefaultMediaSourceFactory(sources)
                )
                .setAudioAttributes(AudioAttributes.DEFAULT, true)
                .setHandleAudioBecomingNoisy(true)
                .setWakeMode(C.WAKE_MODE_LOCAL)
                .build()
        player.addListener(listener)
        val intent =
            PendingIntent.getActivity(
                this,
                0,
                Intent(this, MainActivity::class.java),
                PendingIntent.FLAG_IMMUTABLE,
            )
        remote = RemotePlayer { value ->
            // Queue behind Media3 callbacks. Rust rechecks the session, target and track at
            // delivery.
            main.post {
                if (current === this) {
                    try {
                        exchange("send", value)
                    } catch (_: Exception) {
                        message = "Remote command unavailable"
                    }
                }
            }
        }
        session = MediaSession.Builder(this, player).setSessionActivity(intent).build()
        addSession(session)
        restore()
        current = this
        if (Native.initDevices(android.os.Build.MODEL, DeviceVault(this))) exchange("view", "")
        pulse()
    }

    /** Only the system session and this package can control playback directly. */
    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? =
        if (controllerInfo.isTrusted || controllerInfo.packageName == packageName) session else null

    /** Stop pairing before releasing playback and worker resources. */
    override fun onDestroy() {
        current = null
        main.removeCallbacksAndMessages(null)
        scanner.shutdownNow()
        serviceWorker.shutdownNow()
        streams = emptyMap()
        pendingImport = null
        catalog.close()
        analysis.close()
        cancelMix()
        Native.exchange("close", "")
        savePosition()
        session.release()
        remote.release()
        player.release()
        super.onDestroy()
    }

    /** Reuse bounded app settings. Restoring a controller never starts local audio. */
    private fun restore() {
        volume = prefs.getInt("volume", 50).coerceIn(0, 100)
        tone.settings =
            DoubleArray(12) { i ->
                val limit = if (i < 10) 12.0 else if (i == 10) 2.0 else 1.0
                prefs.getFloat("eq$i", 0f).toDouble().takeIf {
                    it.isFinite() && it in -limit..limit
                } ?: 0.0
            }
        player.shuffleModeEnabled = prefs.getBoolean("shuffle", false)
        player.repeatMode = prefs.getInt("repeat", 0).coerceIn(0, 2)
        trim = prefs.getBoolean("trim", false)
        mix = prefs.getBoolean("mix", false)
        fade = prefs.getBoolean("fade", false)
        adjustGain()
    }

    /** Persist only local controls, no peer state or metadata. */
    private fun saveControls() {
        val edit =
            prefs
                .edit()
                .putInt("volume", volume)
                .putBoolean("fade", fade)
                .putBoolean("trim", trim)
                .putBoolean("mix", mix)
                .putBoolean("shuffle", player.shuffleModeEnabled)
                .putInt("repeat", player.repeatMode)
        tone.settings.forEachIndexed { index, value -> edit.putFloat("eq$index", value.toFloat()) }
        edit.apply()
    }

    /** Persist in source time so restored TRIM does not subtract the quiet lead twice. */
    private fun sourcePosition(): Long =
        player.currentPosition +
            (player.currentMediaItem?.clippingConfiguration?.startPositionMs ?: 0L)

    /** Preserve a local provider ID and position between launches. */
    private fun savePosition() {
        val id = player.currentMediaItem?.mediaId ?: return
        if (id.startsWith("-")) return
        prefs.edit().putString("current", id).putLong("position", sourcePosition()).apply()
    }

    /** Resolve the latest player indexes after navigation or a cancelled background decode. */
    private fun scheduleAnalysis() {
        if (scanning || tracks.isEmpty()) return
        analysis.schedule(
            tracks.getOrNull(player.currentMediaItemIndex),
            tracks.getOrNull(player.nextMediaItemIndex),
        ) { row ->
            if (trim && overlap == null) applyBounds(tracks.indexOf(row))
        }
    }

    /** Periodic gain automation and remote polling continue without a JS timer. */
    private fun pulse() {
        if (ticks % 5 == 0) scheduleAnalysis()
        if (player.isPlaying && (fade || mix)) adjustGain()
        if (++ticks % 30 == 0 && player.isPlaying) savePosition()
        if (ticks % 2 == 0) {
            try {
                exchange(
                    "tick",
                    if (link.optString("status") == "Connected") sharedState().toString() else "",
                )
            } catch (_: Exception) {
                Native.exchange("stop", "")
                remote.refresh(JSONObject(), null, 0)
                online = false
                link = JSONObject()
                message = "Connection closed"
            }
            val action = link.opt("action")
            if (action is JSONObject) local(action)
            if (action is String) local(JSONObject().put(action, true))
        }
        main.postDelayed(
            ::pulse,
            if ((fade || mix) && player.isPlaying) 32 else if (online) 50 else 180,
        )
    }

    /** Replace a measured item and preserve the original source position when toggling TRIM. */
    private fun applyBounds(index: Int) {
        val row = tracks.getOrNull(index) ?: return
        val old = player.getMediaItemAt(index).clippingConfiguration
        val item = if (trim) analysis.report(row)?.apply(row) ?: row.item() else row.item()
        if (item.clippingConfiguration == old) return
        val active = index == player.currentMediaItemIndex
        val position =
            player.currentPosition + old.startPositionMs -
                item.clippingConfiguration.startPositionMs
        // Media3 can reuse an unbounded progressive source when only its clip changes.
        // Insert before removing so a one-track playlist never becomes empty.
        player.addMediaItem(index + 1, item)
        player.removeMediaItem(index)
        if (active) player.seekTo(index, position.coerceAtLeast(0))
    }

    /** Release only the preview. The current player remains the media session owner. */
    private fun cancelMix() {
        overlap?.close()
        overlap = null
    }

    /** Prepare only the current shuffle/repeat successor near its scheduled transition. */
    private fun prepareMix(remaining: Long) {
        val next = player.nextMediaItemIndex
        if (overlap?.index != next) cancelMix()
        if (!mix || failedDeck || overlap != null || player.repeatMode == Player.REPEAT_MODE_ONE)
            return
        val row = tracks.getOrNull(next) ?: return
        if (next == player.currentMediaItemIndex) return
        val item = player.getMediaItemAt(next)
        val clip = item.clippingConfiguration
        val duration =
            if (clip.endPositionMs == C.TIME_END_OF_SOURCE) row.ms
            else clip.endPositionMs - clip.startPositionMs
        val length = Native.overlap(player.duration, duration)
        if (length == 0L || remaining > length + 3500 || remaining < length / 2) return
        overlap = Overlap(this, next, item, length, sources)
    }

    /** Keep the already audible decoder running, then restore navigation around its occurrence. */
    private fun promote(pair: Overlap) {
        overlap = null
        val old = player
        old.removeListener(listener)
        old.pause()
        player = pair.deck
        tone = pair.tone
        player.setAudioAttributes(AudioAttributes.DEFAULT, true)
        val index = pair.index
        if (index > 0) player.addMediaItems(0, (0 until index).map { old.getMediaItemAt(it) })
        if (index + 1 < tracks.size)
            player.addMediaItems((index + 1 until tracks.size).map { old.getMediaItemAt(it) })
        player.repeatMode = old.repeatMode
        player.shuffleModeEnabled = old.shuffleModeEnabled
        player.addListener(listener)
        session.setPlayer(player)
        old.release()
        revision++
        savePosition()
    }

    /** Apply app-only volume and one-second envelopes. Overlap replaces the joining fade. */
    private fun adjustGain() {
        val master = (volume / 100f) * (volume / 100f)
        val remaining = player.duration - player.currentPosition
        if (player.isPlaying && player.duration > 0 && mix) prepareMix(remaining)
        val pair = overlap
        if (pair != null && pair.deck.playerError != null) {
            cancelMix()
            failedDeck = true
            message = "Mix unavailable for this transition."
        } else if (pair != null && player.isPlaying) {
            if (pair.advance(remaining, master, tone.settings)) {
                promote(pair)
                player.volume = master
                return
            }
            if (pair.deck.isPlaying) {
                player.volume = (master - pair.deck.volume).coerceAtLeast(0f)
                return
            }
        }
        val edge = minOf(player.currentPosition, remaining)
        val ramp = minOf(1000L, player.duration / 2).coerceAtLeast(1)
        player.volume =
            if (fade && player.duration > 0) master * (edge / ramp.toFloat()).coerceIn(0f, 1f)
            else master
    }

    /** Serialize navigation off the looper, rechecking the playback target on delivery. */
    internal fun jellyfin(data: JSONObject, finish: (String?) -> Unit) {
        if (browsing || link.optBoolean("remoteSelected")) {
            finish(null)
            return
        }
        val pending = pendingImport
        pendingImport = null
        if (data.has("decision")) {
            finish(decideImport(pending, data))
            return
        }
        browsing = true
        serviceWorker.execute {
            val result = runCatching { catalog.apply(data) }
            if (result.isFailure) android.util.Log.w("ReSolibre", "Jellyfin request failed")
            val snapshot = catalog.snapshot()
            main.post {
                browsing = false
                if (current !== this || result.isFailure) {
                    finish(null)
                    return@post
                }
                val page = result.getOrNull()
                if (page != null) {
                    if (scanning || link.optBoolean("remoteSelected")) {
                        finish(null)
                        return@post
                    }
                    if (page.start == null && tracks.isNotEmpty()) {
                        val choice = PendingImport(++importId, version, page)
                        pendingImport = choice
                        finish(snapshot.put("pendingImport", choice.id).toString())
                        return@post
                    }
                    if (!enqueue(page, replace = false)) {
                        finish(null)
                        return@post
                    }
                }
                if (data.optString("intent") == "disconnect") {
                    val remote = tracks.indices.filter { tracks[it].source != null }
                    if (remote.isNotEmpty()) remove(remote.toSet())
                }
                finish(snapshot.toString())
            }
        }
    }

    /** A decision can only consume the exact pending selection against the same Library. */
    private fun decideImport(pending: PendingImport?, data: JSONObject): String? {
        if (pending == null || data.optLong("pendingImport") != pending.id) return null
        val replace =
            when (data.optString("decision")) {
                "cancel" -> return catalog.snapshot().toString()
                "add" -> false
                "replace" -> true
                else -> return null
            }
        if (scanning || pending.version != version || !enqueue(pending.batch, replace)) return null
        return catalog.snapshot().toString()
    }

    /** Match by login and item ID at commit time, retaining the first occurrence in Library. */
    private fun enqueue(page: MusicPage, replace: Boolean): Boolean {
        val existing = if (replace) emptyList() else tracks
        val positions = mutableMapOf<JellyfinAudio, Int>()
        existing.forEachIndexed { index, track ->
            track.source?.let { positions.putIfAbsent(it, index) }
        }
        val additions = mutableListOf<Track>()
        for (song in page.songs) {
            val source = checkNotNull(song.source)
            if (positions.putIfAbsent(source, existing.size + additions.size) == null) {
                additions.add(song)
            }
        }
        if (existing.size + additions.size > 5000) return false
        if (additions.isNotEmpty()) {
            val items = additions.map { it.item() }
            val sources = additions.associate { it.id to checkNotNull(it.source) }
            if (replace) {
                cancelMix()
                player.pause()
                analysis.invalidate()
                tracks = additions
                streams = sources
                player.setMediaItems(items, 0, 0)
                savePosition()
            } else {
                tracks = tracks + additions
                streams = streams + sources
                player.addMediaItems(items)
            }
            version++
            revision++
        }
        if (page.start != null) {
            val selected = checkNotNull(page.songs[page.start].source)
            cancelMix()
            player.seekToDefaultPosition(positions.getValue(selected))
            startAudio()
            scheduleAnalysis()
        }
        return true
    }

    /** Install a successful catalog atomically. Rescans preserve the active occurrence. */
    private fun scan() {
        if (scanning) return
        scanning = true
        scanner.execute {
            val result = runCatching { readLibrary(this) }
            val localItems = result.getOrNull()?.map { it.item() }
            main.post {
                if (current !== this) return@post
                scanning = false
                if (localItems == null) {
                    message = "Cannot read music. Check the audio permission."
                    return@post
                }
                // A local rescan never removes an authenticated music page.
                val remote = tracks.filter { it.source != null }
                val limit = 5000 - remote.size
                val items = localItems.take(limit) + remote.map { it.item() }
                val id = player.currentMediaItem?.mediaId ?: prefs.getString("current", null)
                val index = items.indexOfFirst { it.mediaId == id }
                val position =
                    if (player.currentMediaItem == null) prefs.getLong("position", 0)
                    else sourcePosition()
                if (index < 0) player.pause()
                cancelMix()
                analysis.invalidate()
                tracks = result.getOrThrow().take(limit) + remote
                version++
                revision++
                if (items.isEmpty()) player.clearMediaItems()
                else
                    player.setMediaItems(
                        items,
                        index.coerceAtLeast(0),
                        if (index < 0) 0 else position.coerceIn(0, tracks[index].ms),
                    )
                message = if (items.size == 5000) "Showing the first 5,000 songs." else ""
            }
        }
    }

    /** Coalesce rapid skips. A fresh scan creates new track objects even for reused IDs. */
    private fun localFacts(row: Track?): JSONObject? {
        if (row?.source != null) {
            if (player.playbackState != Player.STATE_READY) return null
            return player.audioFormat?.let { streamFacts(it) }
        }
        if (row === inspected) return facts
        if (row == null || inspecting || scanning) return null
        inspecting = true
        scanner.execute {
            val result = runCatching { readStreamInfo(this, row) }
            val cover = playerArtwork(this, row)
            main.post {
                inspecting = false
                if (current !== this || row !== tracks.getOrNull(player.currentMediaItemIndex))
                    return@post
                inspected = row
                localCover = cover
                facts = result.getOrNull()
                if (result.isFailure) android.util.Log.w("ReSolibre", "Source format unavailable")
            }
        }
        return null
    }

    /** Share only a requested page of labels and the currently observed media, after approval. */
    private fun sharedState(): JSONObject {
        val index = player.currentMediaItemIndex
        val row = tracks.getOrNull(index)
        val cover = if (row != null && row === inspected) localCover else ""
        if (cover !== sentCover) {
            checkNotNull(Native.exchange("art", cover))
            sentCover = cover
        }
        val first = link.optInt("offset").coerceIn(0, tracks.size)
        val queue = JSONArray()
        for (i in first until minOf(first + 48, tracks.size)) {
            val track = tracks[i]
            val name =
                if (track.artist.isEmpty()) track.title else track.artist + " · " + track.title
            queue.put(JSONObject().put("title", name).put("duration", track.ms / 1000))
        }
        return snapshot()
            .put("queue", queue)
            .put("first", first)
            .put("catalog", version)
            .put("index", index.takeIf { row != null })
            .put("artist", row?.artist.orEmpty())
            .put("format", localFacts(row))
            .put("bpm", analysis.report(row)?.bpm)
            .put("shuffle", player.shuffleModeEnabled)
            .put("repeat", player.repeatMode)
            .put("trim", trim)
            .put("fade", if (fade) 3 else 0)
            .put("mix", mix)
    }

    /** These transport values belong to the phone regardless of the controller target. */
    private fun snapshot(): JSONObject {
        val row = tracks.getOrNull(player.currentMediaItemIndex)
        val eq = tone.settings
        // An idle restored player may already have a TRIM clip before Media3 prepares.
        val clip = player.currentMediaItem?.clippingConfiguration
        val duration =
            when {
                player.duration > 0 -> player.duration
                clip != null && clip.endPositionMs > clip.startPositionMs ->
                    clip.endPositionMs - clip.startPositionMs
                else -> row?.ms ?: 0L
            }
        return JSONObject()
            .put("revision", revision)
            .put("title", row?.title.orEmpty())
            .put("playing", player.isPlaying)
            .put("duration", duration / 1000)
            .put("position", player.currentPosition.coerceAtLeast(0) / 1000)
            .put("volume", volume)
            .put("enabled", eq[11] == 1.0)
            .put("bands", JSONArray(eq.take(10)))
            .put("preamp", eq[10])
            .put("total", tracks.size)
    }

    /** Share a validated command path between local controls and the paired device. */
    private fun control(a: JSONObject) {
        val eq = tone.settings.copyOf()
        when {
            a.has("play") ->
                if (a.getBoolean("play")) startAudio()
                else {
                    player.pause()
                    savePosition()
                }
            a.has("select") -> {
                val index = a.getInt("select")
                if (index !in tracks.indices) return
                player.seekToDefaultPosition(index)
                startAudio()
                scheduleAnalysis()
            }
            a.has("next") -> player.seekToNextMediaItem()
            a.has("previous") -> player.seekToPrevious()
            a.has("seek") ->
                player.seekTo(a.getLong("seek").coerceIn(0, snapshot().getLong("duration")) * 1000)
            a.has("volume") -> volume = a.getInt("volume").coerceIn(0, 100)
            a.has("enabled") -> eq[11] = if (a.getBoolean("enabled")) 1.0 else 0.0
            a.has("band") -> {
                val band = a.getJSONObject("band")
                val index = band.getInt("index")
                if (index !in 0..9) return
                eq[index] = band.getDouble("db").coerceIn(-12.0, 12.0)
            }
            a.has("preamp") -> eq[10] = a.getDouble("preamp").coerceIn(-2.0, 2.0)
            else -> return
        }
        tone.settings = eq
        adjustGain()
        saveControls()
    }

    /** Retry a failed item or replay after the queue ended. */
    private fun startAudio() {
        if (tracks.isEmpty()) return
        message = ""
        if (player.playbackState == Player.STATE_ENDED) player.seekToDefaultPosition()
        if (player.playbackState == Player.STATE_IDLE) player.prepare()
        player.play()
    }

    /** Local-only convenience settings are not in the protocol allowlist. */
    private fun local(a: JSONObject) {
        if (a.has("shuffle") || a.has("repeat")) cancelMix()
        when {
            a.has("stop") -> {
                cancelMix()
                player.pause()
                player.seekTo(0)
            }
            a.has("shuffle") -> player.shuffleModeEnabled = !player.shuffleModeEnabled
            a.has("repeat") -> player.repeatMode = (player.repeatMode + 1) % 3
            a.has("trim") -> {
                cancelMix()
                trim = !trim
                for (i in tracks.indices) if (analysis.report(tracks[i]) != null) applyBounds(i)
            }
            a.has("mix") -> {
                mix = !mix
                if (!mix) cancelMix()
            }
            a.has("fade") -> fade = !fade
            a.has("reset") -> tone.settings = DoubleArray(12)
            else -> {
                control(a)
                return
            }
        }
        adjustGain()
        saveControls()
    }

    /** Keep pairing errors visible without passing native diagnostics through React. */
    private fun exchange(op: String, value: String) {
        if (op in listOf("join", "addDevice", "discover", "stop", "disable", "confirm", "send"))
            message = ""
        link = JSONObject(Native.exchange(op, value) ?: error("Invalid state"))
        if (!link.isNull("error")) message = link.getString("error")
        val peer = link.optJSONObject("peer")
        if (link.has("art") || peer == null) {
            remoteCover = link.remove("art") as? String ?: ""
            remoteImage = ""
            remotePng = null
            convertCover()
        }
        if (remoteImage.isNotEmpty()) peer?.put("coverId", coverId)
        val selected = link.optBoolean("remoteSelected")
        if (selected) remote.refresh(link, remotePng, coverId)
        val owner: Player = if (selected) remote else player
        if (session.player !== owner) session.setPlayer(owner)
        if (!selected) remote.refresh(JSONObject(), null, 0)
        online =
            link.optString("status").let {
                it == "Connecting" || it == "Connected" || it.startsWith("Compare ")
            }
    }

    /** Keep at most one conversion running and discard results from earlier songs or sessions. */
    private fun convertCover() {
        if (converting || remoteCover.isEmpty()) return
        val source = remoteCover
        converting = true
        scanner.execute {
            val png = runCatching { peerImage(source) }.getOrNull()
            val image =
                if (png == null) ""
                else
                    "data:image/png;base64," +
                        android.util.Base64.encodeToString(png, android.util.Base64.NO_WRAP)
            main.post {
                converting = false
                if (current !== this) return@post
                if (remoteCover !== source) {
                    convertCover()
                    return@post
                }
                if (image.isEmpty()) android.util.Log.w("ReSolibre", "Remote cover unavailable")
                remotePng = png
                remoteImage = image
                coverId++
            }
        }
    }

    /** Resolve local selection offsets only against their original scan. No provider writes. */
    private fun batch(command: String, data: JSONObject) {
        if (scanning || data.getInt("version") != version) return
        val rows = data.getJSONArray("rows")
        if (rows.length() !in 1..tracks.size) return
        val selection = (0 until rows.length()).map { rows.getInt(it) }.toSet()
        if (selection.size != rows.length() || !selection.all { it in tracks.indices }) return
        if (command == "analyze") {
            analysis.prioritize(selection.map { tracks[it] })
            return
        }
        remove(selection)
    }

    /** Drop queue occurrences and their session references without touching provider files. */
    private fun remove(selection: Set<Int>) {
        analysis.cancel()
        cancelMix()
        val previous = player.currentMediaItemIndex
        if (previous in selection) player.pause()
        val survivors = tracks.indices.filterNot { it in selection }
        val items = survivors.map { player.getMediaItemAt(it) }
        tracks = survivors.map { tracks[it] }
        streams = streams - selection.map { player.getMediaItemAt(it).mediaId.toLong() }.toSet()
        analysis.retain(tracks)
        version++
        revision++
        if (items.isEmpty()) player.clearMediaItems()
        else if (previous in selection) {
            val next = survivors.indexOfFirst { it > previous }
            player.setMediaItems(items, if (next < 0) items.lastIndex else next, 0)
        } else {
            // Remove consecutive groups in reverse order to keep the current decoder alive.
            var last = items.size + selection.size - 1
            while (last >= 0) {
                if (last !in selection) {
                    last--
                    continue
                }
                val end = last + 1
                while (last in selection) last--
                player.removeMediaItems(last + 1, end)
            }
        }
        savePosition()
    }

    /** Local UI bridge. Read the catalog in small pages only when its revision changes. */
    internal fun handle(command: String, data: JSONObject): JSONObject {
        when (command) {
            "scan" -> scan()
            "analyze",
            "remove" -> batch(command, data)
            "cancel" -> analysis.cancel()
            "page" -> {
                val offset = data.getInt("offset").coerceIn(0, tracks.size)
                return JSONObject()
                    .put("version", version)
                    .put(
                        "rows",
                        JSONArray(
                            tracks.subList(offset, minOf(tracks.size, offset + 200)).map {
                                it.row()
                            }
                        ),
                    )
            }
            "control" ->
                if (!link.optBoolean("remoteSelected") && data.getLong("revision") == revision)
                    local(data.getJSONObject("action"))
            "peerImage" -> {
                if (
                    data.getLong("session") != link.getLong("session") ||
                        data.getLong("coverId") != coverId ||
                        link.isNull("peer")
                )
                    return JSONObject()
                return JSONObject().put("cover", remoteImage)
            }
            "remotePage" ->
                return JSONObject(Native.exchange("rows", data.getString("value")) ?: "{}")
            "addDevice",
            "discover",
            "disable",
            "forget",
            "forgetAll",
            "join",
            "selectDevice",
            "stop",
            "confirm",
            "send" -> exchange(command, data.optString("value"))
            "view" -> Unit
            else -> error("Unknown operation")
        }
        val row = tracks.getOrNull(player.currentMediaItemIndex)
        val incoming = overlap?.takeIf { it.deck.isPlaying }?.let { tracks.getOrNull(it.index) }
        return snapshot()
            .put("format", localFacts(row))
            .put("index", player.currentMediaItemIndex)
            .put("shuffle", player.shuffleModeEnabled)
            .put("repeat", player.repeatMode)
            .put("fade", fade)
            .put("trim", trim)
            .put("mix", mix)
            .put("scanning", scanning)
            .put("pending", analysis.pending)
            .put("analyzed", analysis.analyzed)
            .put("unavailable", analysis.unavailable)
            .put("version", version)
            .put("message", message)
            .put("link", link)
            .put("bpm", analysis.report(row)?.bpm)
            .put("incoming", incoming?.title)
            .put("incomingBpm", analysis.report(incoming)?.bpm)
            .put("buffering", player.playbackState == Player.STATE_BUFFERING)
    }
}
