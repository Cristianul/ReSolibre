package com.resolibre

import android.content.Context
import androidx.media3.common.C
import androidx.media3.common.audio.AudioProcessor
import androidx.media3.common.audio.BaseAudioProcessor
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.DefaultAudioSink
import java.nio.ByteBuffer

internal object Native {
    /** Cancel work scheduled for an obsolete catalog. */
    external fun cancel(version: Long)

    /** Read unprocessed original audio on a single bounded worker. */
    external fun measure(fd: Int, version: Long): String?

    /** Apply the portable codec classification and verify a bounded FLAC header. */
    external fun describe(mime: String, rate: Int, channels: Int, header: ByteArray): String?

    /** Shared transition plan in source milliseconds. */
    external fun overlap(current: Long, next: Long): Long

    init {
        System.loadLibrary("resolibre_mobile")
    }

    /** Attach a service-owned platform store before any pairing traffic. */
    external fun initDevices(name: String, vault: DeviceVault): Boolean

    /** Exchange service state with the same bounded LAN implementation as desktop. */
    external fun exchange(op: String, data: String): String?

    /** Process the exclusive output buffer synchronously, without retaining its address. */
    external fun render(
        buffer: ByteBuffer,
        bytes: Int,
        rate: Int,
        channels: Int,
        eq: DoubleArray,
        flush: Boolean,
    )
}

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class Tone : BaseAudioProcessor() {
    @Volatile var settings = DoubleArray(12)
    private var resetHistory = true

    /** Media3 converts decoder output to signed 16-bit before this processor. */
    override fun onConfigure(input: AudioProcessor.AudioFormat): AudioProcessor.AudioFormat =
        if (input.encoding == C.ENCODING_PCM_16BIT && input.channelCount in 1..8) input
        else AudioProcessor.AudioFormat.NOT_SET

    /** Seek and stream transitions must not carry over filter history. */
    override fun onFlush() {
        resetHistory = true
    }

    /** Never alter the decoder's input or share mutable coefficients across threads. */
    override fun queueInput(input: ByteBuffer) {
        val count = input.remaining()
        // Media3 uses the same empty buffer sentinel on both sides when draining.
        if (count == 0) return
        val out = replaceOutputBuffer(count)
        out.put(input)
        out.flip()
        val values = settings
        if (values[11] == 0.0) {
            resetHistory = true
            return
        }
        Native.render(
            out,
            count,
            inputAudioFormat.sampleRate,
            inputAudioFormat.channelCount,
            values,
            resetHistory,
        )
        resetHistory = false
    }
}

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class Renderers(context: Context, private val tone: Tone) :
    DefaultRenderersFactory(context) {
    /** Use the application PCM graph on every device, independent of system EQ availability. */
    override fun buildAudioSink(
        context: Context,
        enableFloatOutput: Boolean,
        enableAudioTrackPlaybackParams: Boolean,
    ): AudioSink = DefaultAudioSink.Builder(context).setAudioProcessors(arrayOf(tone)).build()
}
