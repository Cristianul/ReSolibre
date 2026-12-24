package com.resolibre

import android.content.ContentUris
import android.content.Context
import android.provider.MediaStore.Audio.Media
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import org.json.JSONObject

internal data class Track(
    val id: Long,
    val title: String,
    val artist: String,
    val album: Long,
    val ms: Long,
    val source: JellyfinAudio? = null,
) {
    /** Use opaque queue IDs for streams, including when rebuilding a clipped item. */
    fun item(): MediaItem =
        MediaItem.Builder()
            .setUri(
                if (source == null) ContentUris.withAppendedId(Media.EXTERNAL_CONTENT_URI, id)
                else android.net.Uri.parse("jellyfin:$id")
            )
            .setMediaId(id.toString())
            .setMediaMetadata(MediaMetadata.Builder().setTitle(title).setArtist(artist).build())
            .build()

    /** Return labels for the local view, never paths. */
    fun row(): JSONObject =
        JSONObject()
            .put("id", id.toString())
            .put("title", title)
            .put("artist", artist)
            .put("album", album.toString())
            .put("ms", ms)
}

/** Remove controls and bound UTF-8 output before sharing display text. */
internal fun label(value: String?): String =
    value.orEmpty().filterNot { it.isISOControl() }.take(90).trim()

/** Scan a bounded music-only collection off the UI thread, preserving prior state on failure. */
internal fun readLibrary(context: Context): List<Track> {
    val result = mutableListOf<Track>()
    val columns = arrayOf(Media._ID, Media.TITLE, Media.ARTIST, Media.ALBUM_ID, Media.DURATION)
    val cursor =
        context.contentResolver.query(
            Media.EXTERNAL_CONTENT_URI,
            columns,
            "is_music != 0",
            null,
            "title COLLATE NOCASE, _id",
        ) ?: error("No audio provider")
    cursor.use {
        while (!Thread.currentThread().isInterrupted && it.moveToNext() && result.size < 5000) {
            val artist = label(it.getString(2)).takeUnless { name -> name == "<unknown>" }.orEmpty()
            result.add(
                Track(
                    it.getLong(0),
                    label(it.getString(1)).ifEmpty { "Untitled" },
                    artist,
                    it.getLong(3),
                    it.getLong(4).coerceIn(0, Int.MAX_VALUE.toLong()),
                )
            )
        }
    }
    return result
}
