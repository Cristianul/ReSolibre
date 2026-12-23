package com.resolibre

import android.content.ContentUris
import android.content.Context
import android.graphics.Bitmap
import android.os.Build
import android.provider.MediaStore.Audio.Media
import android.util.Base64
import android.util.Size
import java.io.ByteArrayOutputStream

private const val SIDE = 512

/** Request player-size artwork on the catalog worker. Never export its URI or original. */
internal fun playerArtwork(context: Context, row: Track): String {
    if (Build.VERSION.SDK_INT < 29) return ""
    val uri = ContentUris.withAppendedId(Media.EXTERNAL_CONTENT_URI, row.id)
    return runCatching {
            val original = context.contentResolver.loadThumbnail(uri, Size(SIDE, SIDE), null)
            val scaled = Bitmap.createScaledBitmap(original, SIDE, SIDE, true)
            val pixels = IntArray(SIDE * SIDE)
            scaled.getPixels(pixels, 0, SIDE, 0, 0, SIDE, SIDE)
            val rgb = ByteArray(pixels.size * 3)
            for ((i, pixel) in pixels.withIndex()) {
                rgb[i * 3] = (pixel shr 16).toByte()
                rgb[i * 3 + 1] = (pixel shr 8).toByte()
                rgb[i * 3 + 2] = pixel.toByte()
            }
            Base64.encodeToString(rgb, Base64.NO_WRAP)
        }
        .getOrDefault("")
}

/** Encode validated fixed-size pixels for React. No remote URI or encoded media is accepted. */
internal fun peerImage(encoded: String): ByteArray? {
    if (encoded.length != SIDE * SIDE * 4) return null
    val rgb = Base64.decode(encoded, Base64.NO_WRAP)
    if (rgb.size != SIDE * SIDE * 3) return null
    val pixels =
        IntArray(SIDE * SIDE) { i ->
            android.graphics.Color.rgb(
                rgb[i * 3].toInt() and 255,
                rgb[i * 3 + 1].toInt() and 255,
                rgb[i * 3 + 2].toInt() and 255,
            )
        }
    val image = Bitmap.createBitmap(pixels, SIDE, SIDE, Bitmap.Config.ARGB_8888)
    val output = ByteArrayOutputStream()
    if (!image.compress(Bitmap.CompressFormat.PNG, 100, output)) return null
    return output.toByteArray()
}
