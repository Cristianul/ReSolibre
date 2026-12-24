package com.resolibre

import android.content.Context
import androidx.media3.common.*
import androidx.media3.exoplayer.ExoPlayer

/** A single prepared decoder. It has no separate queue authority or audio focus. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class Overlap(
    context: Context,
    val index: Int,
    item: MediaItem,
    val length: Long,
    sources: androidx.media3.datasource.DataSource.Factory,
) {
    val tone = Tone()
    val deck: ExoPlayer =
        ExoPlayer.Builder(context, Renderers(context, tone))
            .setMediaSourceFactory(
                androidx.media3.exoplayer.source.DefaultMediaSourceFactory(sources)
            )
            .setAudioAttributes(AudioAttributes.DEFAULT, false)
            .setHandleAudioBecomingNoisy(true)
            .setWakeMode(C.WAKE_MODE_LOCAL)
            .build()
    private var started = false

    init {
        deck.volume = 0f
        deck.setMediaItem(item)
        deck.prepare()
    }

    /** Pause both streams immediately on interruption or transport pause. */
    fun pause() {
        deck.pause()
    }

    /** Mix against source time with complementary gains and no unverified tempo changes. */
    fun advance(remaining: Long, master: Float, settings: DoubleArray): Boolean {
        tone.settings = settings
        if (remaining > length || deck.playbackState != Player.STATE_READY) return false
        if (!started || !deck.playWhenReady) {
            started = true
            deck.play()
        }
        val gain = (1f - remaining.toFloat() / length).coerceIn(0f, 1f)
        deck.volume = master * gain
        return remaining <= 125 && deck.isPlaying
    }

    /** Discard unpromoted audio on failure, seek, skip or changed successor. */
    fun close() {
        deck.release()
    }
}
