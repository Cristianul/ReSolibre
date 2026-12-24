package com.resolibre

import android.content.ContentUris
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore.Audio.Media
import androidx.media3.common.MediaItem
import java.util.concurrent.Executors
import org.json.JSONArray

internal data class Report(val start: Long, val end: Long, val bpm: Double?) {
    /** Use the media session's clipped timeline for transport, seeks and notification position. */
    fun apply(track: Track): MediaItem {
        if (start == 0L && end == track.ms) return track.item()
        val clip =
            MediaItem.ClippingConfiguration.Builder()
                .setStartPositionMs(start)
                .setEndPositionMs(end)
                .build()
        return track.item().buildUpon().setClippingConfiguration(clip).build()
    }
}

internal class Analysis(private val context: Context, private val reschedule: () -> Unit) {
    private val worker = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    // A Jellyfin-only session may start without ever running a MediaStore scan.
    @Volatile private var generation = System.nanoTime().also { Native.cancel(it) }
    private var active: Track? = null
    private var interrupted = false
    private val queue = linkedSetOf<Track>()
    val pending
        get() = queue.size

    var unavailable = 0
        private set

    val analyzed
        get() = results.size - unavailable

    /** Refresh explicitly selected rows without retaining duplicates. */
    fun prioritize(selection: List<Track>) {
        for (row in selection) {
            if (results.containsKey(row.id) && results.remove(row.id) == null) unavailable--
            queue.add(row)
        }
    }

    /** Abandon batch requests without invalidating existing measurements. */
    fun cancel() {
        interrupted = false
        Native.cancel(++generation)
        queue.clear()
    }

    private val results = mutableMapOf<Long, Report?>()

    /** Release obsolete summaries and interrupt any outstanding decode between packets. */
    fun invalidate() {
        cancel()
        unavailable = 0
        results.clear()
    }

    /** Reconcile counters with the visible queue after rows are removed. */
    fun retain(tracks: List<Track>) {
        results.keys.retainAll(tracks.map { it.id }.toSet())
        unavailable = results.values.count { it == null }
    }

    /** Stop accepting work when the service is released. */
    fun close() {
        invalidate()
        worker.shutdownNow()
    }

    /** Use only summaries measured since the last explicit MediaStore refresh. */
    fun report(track: Track?): Report? = results[track?.id]

    /** Read the active track, then its actual successor, with no pending backlog. */
    fun schedule(track: Track?, next: Track?, done: (Track) -> Unit) {
        if (active != null) {
            // Keep the batch intact and resolve the latest selection after the decoder stops.
            if (
                !interrupted && track != null && track != active && !results.containsKey(track.id)
            ) {
                interrupted = true
                Native.cancel(++generation)
            }
            return
        }
        val row =
            listOfNotNull(track, next).firstOrNull { !results.containsKey(it.id) }
                ?: queue.firstOrNull()
                ?: return
        val job = generation
        active = row
        worker.execute {
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND)
            val result = runCatching { analyze(row, job) }.getOrNull()
            main.post {
                active = null
                if (interrupted) {
                    interrupted = false
                    reschedule()
                    return@post
                }
                if (job != generation) return@post
                queue.remove(row)
                if (result == null) unavailable++
                results[row.id] = result
                done(row)
            }
        }
    }

    /**
     * Use one unlinked, private scratch file so the same decoder can seek without holding an album
     * in memory. Cancellation drops both descriptors and the partial response.
     */
    private fun measureStream(audio: JellyfinAudio, job: Long): String? {
        audio.api.stream(audio.id, 0, analysis = true).use { response ->
            val body = checkNotNull(response.body)
            val size = body.contentLength()
            if (size !in 1..128L * 1024 * 1024 || context.cacheDir.usableSpace < size + 16777216)
                return null
            val file = java.io.File.createTempFile("measure-", ".tmp", context.cacheDir)
            try {
                file.outputStream().use { output ->
                    android.os.ParcelFileDescriptor.open(
                            file,
                            android.os.ParcelFileDescriptor.MODE_READ_ONLY,
                        )
                        .use { input ->
                            check(file.delete())
                            if (!copyAudio(body.byteStream(), output, size, job)) return null
                            return Native.measure(input.fd, job)
                        }
                }
            } finally {
                if (file.exists()) file.delete()
            }
        }
    }

    /** Reject short responses and stop at the next block after navigation or cancellation. */
    private fun copyAudio(
        input: java.io.InputStream,
        output: java.io.OutputStream,
        size: Long,
        job: Long,
    ): Boolean {
        val buffer = ByteArray(65536)
        var remaining = size
        while (remaining > 0 && generation == job) {
            val count = input.read(buffer, 0, minOf(remaining, buffer.size.toLong()).toInt())
            if (count <= 0) return false
            output.write(buffer, 0, count)
            remaining -= count
        }
        return remaining == 0L && generation == job
    }

    /** Require agreement between decoder and source duration before applying clip boundaries. */
    private fun analyze(track: Track, job: Long): Report? {
        if (track.ms !in 1..900000L) return null
        val raw =
            if (track.source != null) {
                measureStream(track.source, job)
            } else {
                val uri = ContentUris.withAppendedId(Media.EXTERNAL_CONTENT_URI, track.id)
                context.contentResolver.openFileDescriptor(uri, "r")?.use {
                    Native.measure(it.fd, job)
                }
            } ?: return null
        if (raw == "null") return null
        val values = JSONArray(raw)
        val duration = values.getLong(2)
        if (kotlin.math.abs(duration - track.ms) > 100) return null
        val start = values.getLong(0)
        val end = if (values.getLong(1) == duration) track.ms else values.getLong(1)
        if (end <= start || end > track.ms) return null
        return Report(start, end, values.optDouble(3).takeIf { it.isFinite() })
    }
}
