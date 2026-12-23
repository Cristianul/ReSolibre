package com.resolibre

import android.os.Looper
import androidx.media3.common.*
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import org.json.JSONArray
import org.json.JSONObject

/** A Media3 projection of the selected peer. It never opens a source or takes audio focus. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class RemotePlayer(private val send: (String) -> Unit) :
    SimpleBasePlayer(Looper.getMainLooper()) {
    private val device = DeviceInfo.Builder(DeviceInfo.PLAYBACK_TYPE_REMOTE).build()
    private var track: RemoteTrack? = null
    private var current = State.Builder().setDeviceInfo(device).build()
    private var position = -1L
    private var playing = false

    /** Compare only the fields that change the session's current item, including late covers. */
    private data class RemoteTrack(
        val session: Long,
        val revision: Long,
        val title: String,
        val artist: String,
        val destination: String,
        val duration: Long,
        val coverId: Long,
        val canSkip: Boolean,
    )

    /** Publish changes from the authenticated stream, never from speculative UI gestures. */
    fun refresh(link: JSONObject, image: ByteArray?, coverId: Long) {
        val peer = link.optJSONObject("peer")?.takeIf { link.optBoolean("external") }
        if (peer == null || peer.isNull("index")) {
            if (track == null) return
            track = null
            current = State.Builder().setDeviceInfo(device).build()
            invalidateState()
            return
        }

        val next =
            RemoteTrack(
                link.getLong("session"),
                peer.getLong("revision"),
                peer.optString("title"),
                peer.optString("artist"),
                link.optString("device"),
                peer.optLong("duration") * 1000L,
                if (image == null) -1 else coverId,
                peer.optInt("total") > 1,
            )
        val now = peer.optLong("position") * 1000L
        val active = peer.optBoolean("playing")
        if (track == next && now == position && playing == active) return

        val changed = next != track
        val builder =
            if (changed) describe(next, image) else current.buildUpon().clearPositionDiscontinuity()
        if (!changed && (now < position || now - position > 1500 || !active && now != position)) {
            builder.setPositionDiscontinuity(Player.DISCONTINUITY_REASON_SEEK, now)
        }
        playing = active
        position = now
        track = next
        current =
            builder
                .setPlayWhenReady(active, Player.PLAY_WHEN_READY_CHANGE_REASON_REMOTE)
                .setContentPositionMs(now)
                .build()
        invalidateState()
    }

    /** Give BasePlayer adjacent skip targets without exporting the peer queue or local URIs. */
    private fun describe(item: RemoteTrack, image: ByteArray?): State.Builder {
        val id = "${item.session}/${item.revision}"
        val metadata =
            MediaMetadata.Builder()
                .setTitle(item.title.ifBlank { item.destination })
                .setArtist(
                    listOf(item.artist, item.destination)
                        .filter { it.isNotBlank() }
                        .joinToString(" · ")
                )
        if (image != null) metadata.setArtworkData(image, MediaMetadata.PICTURE_TYPE_FRONT_COVER)
        val info = metadata.build()
        val active =
            MediaItemData.Builder(id)
                .setMediaItem(MediaItem.Builder().setMediaId(id).setMediaMetadata(info).build())
                .setMediaMetadata(info)
                .setDurationUs(if (item.duration > 0) item.duration * 1000 else C.TIME_UNSET)
                .setIsSeekable(item.duration > 0)
                .build()

        val commands =
            Player.Commands.Builder()
                .addAll(
                    Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
                    Player.COMMAND_GET_METADATA,
                    Player.COMMAND_PLAY_PAUSE,
                    Player.COMMAND_STOP,
                    Player.COMMAND_RELEASE,
                )
        if (item.duration > 0) commands.add(Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM)
        val items =
            if (item.canSkip) {
                commands.addAll(
                    Player.COMMAND_SEEK_TO_NEXT,
                    Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM,
                    Player.COMMAND_SEEK_TO_PREVIOUS,
                    Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM,
                )
                listOf(
                    MediaItemData.Builder("back").build(),
                    active,
                    MediaItemData.Builder("forward").build(),
                )
            } else listOf(active)
        return State.Builder()
            .setDeviceInfo(device)
            .setAvailableCommands(commands.build())
            .setPlaylist(items)
            .setCurrentMediaItemIndex(if (item.canSkip) 1 else 0)
            .setPlaybackState(Player.STATE_READY)
    }

    /** Keep this session idle on disconnect until a new snapshot arrives. */
    override fun getState(): State = current

    /** Pass the displayed occurrence to the same revision-checked sender as the app. */
    private fun dispatch(action: Any): ListenableFuture<*> {
        val item = track
        if (item != null)
            send(JSONArray().put(item.session).put(item.revision).put(action).toString())
        return Futures.immediateVoidFuture()
    }

    /** Control only the remote transport, even when local audio is loaded. */
    override fun handleSetPlayWhenReady(playWhenReady: Boolean) =
        dispatch(JSONObject().put("play", playWhenReady))

    /** Stop only the selected remote queue. */
    override fun handleStop() = dispatch("stop")

    /** Route skip commands by intent. Media3 indexes refer only to this short timeline. */
    override fun handleSeek(
        mediaItemIndex: Int,
        positionMs: Long,
        seekCommand: Int,
    ): ListenableFuture<*> {
        return when (seekCommand) {
            Player.COMMAND_SEEK_TO_PREVIOUS,
            Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> dispatch("previous")
            Player.COMMAND_SEEK_TO_NEXT,
            Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> dispatch("next")
            Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM -> {
                val duration = track?.duration ?: 0
                if (duration <= 0 || positionMs !in 0..duration)
                    return Futures.immediateVoidFuture()
                dispatch(JSONObject().put("seek", (positionMs + 500L) / 1000))
            }
            else -> Futures.immediateVoidFuture()
        }
    }
}
