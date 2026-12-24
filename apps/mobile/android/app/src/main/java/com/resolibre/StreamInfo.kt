package com.resolibre

import android.content.ContentUris
import android.content.Context
import android.media.MediaFormat
import android.provider.MediaStore.Audio.Media
import android.system.Os
import androidx.media3.exoplayer.MediaExtractorCompat
import org.json.JSONObject

/** Inspect one local source on the catalog worker, independently of tempo and playback. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal fun readStreamInfo(context: Context, track: Track): JSONObject? {
    val uri = ContentUris.withAppendedId(Media.EXTERNAL_CONTENT_URI, track.id)
    context.contentResolver.openFileDescriptor(uri, "r")?.use { file ->
        val extractor = MediaExtractorCompat(context)
        try {
            extractor.setDataSource(file.fileDescriptor)
            if (extractor.trackCount !in 1..32) return null
            // Do not guess which language or stream the player will select.
            val audio =
                (0 until extractor.trackCount)
                    .map { extractor.getTrackFormat(it) }
                    .singleOrNull {
                        it.getString(MediaFormat.KEY_MIME)?.startsWith("audio/") == true
                    } ?: return null
            val mime =
                audio.getString(MediaFormat.KEY_MIME)?.takeIf { it.length <= 64 } ?: return null
            val rate = audio.number(MediaFormat.KEY_SAMPLE_RATE)
            val channels = audio.number(MediaFormat.KEY_CHANNEL_COUNT)
            val header = ByteArray(42)
            if (mime == "audio/flac") {
                val count = runCatching {
                    Os.pread(file.fileDescriptor, header, 0, header.size, 0L)
                }
                if (count.getOrNull() != header.size) header.fill(0)
            }
            val description = Native.describe(mime, rate, channels, header) ?: return null
            val result = JSONObject(description)
            val bitrate = audio.number(MediaFormat.KEY_BIT_RATE)
            if (!result.getBoolean("lossless") && bitrate in 1000..10000000) {
                result.put("kbps", (bitrate + 500) / 1000)
            }
            return result
        } finally {
            extractor.release()
        }
    }
    return null
}

/** Android versions before API 29 have no default-value overload. */
private fun MediaFormat.number(key: String): Int = if (containsKey(key)) getInteger(key) else -1

/** Use the active decoder input for streams without opening another network request. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal fun streamFacts(format: androidx.media3.common.Format): JSONObject? {
    val mime = format.sampleMimeType?.takeIf { it.length <= 64 } ?: return null
    val prefix =
        format.initializationData.firstOrNull()?.takeIf { it.size >= 42 }?.copyOf(42)
            ?: ByteArray(0)
    val raw = Native.describe(mime, format.sampleRate, format.channelCount, prefix) ?: return null
    val result = JSONObject(raw)
    if (!result.getBoolean("lossless") && format.averageBitrate in 1000..10000000) {
        result.put("kbps", (format.averageBitrate + 500) / 1000)
    }
    return result
}
