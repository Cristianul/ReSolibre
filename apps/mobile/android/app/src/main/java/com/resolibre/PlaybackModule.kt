package com.resolibre

import android.content.Intent
import com.facebook.react.ReactPackage
import com.facebook.react.bridge.NativeModule
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod
import com.facebook.react.uimanager.ViewManager
import org.json.JSONObject

class PlaybackPackage : ReactPackage {
    /** Register a service bridge without custom native views. */
    override fun createNativeModules(context: ReactApplicationContext): List<NativeModule> =
        listOf(PlaybackModule(context))

    /** The UI uses portable React Native components. */
    override fun createViewManagers(context: ReactApplicationContext): List<ViewManager<*, *>> =
        emptyList()
}

class PlaybackModule(private val context: ReactApplicationContext) :
    ReactContextBaseJavaModule(context) {
    /** Public bridge name on both mobile platforms. */
    override fun getName() = "Playback"

    /**
     * Serialize all local commands on the service looper. No raw files or network messages from JS.
     */
    @ReactMethod
    fun request(command: String, data: String, promise: Promise) {
        context.runOnUiQueueThread {
            try {
                val service = Playback.current
                if (service == null) {
                    if (context.currentActivity != null)
                        context.startService(Intent(context, Playback::class.java))
                    promise.resolve(null)
                } else {
                    if (!com.facebook.react.modules.fresco.FrescoModule.hasBeenInitialized()) {
                        promise.resolve(null)
                        return@runOnUiQueueThread
                    }
                    if (command == "jellyfin") {
                        service.jellyfin(JSONObject(data)) { result ->
                            if (result == null) promise.reject("catalog", "Jellyfin unavailable")
                            else promise.resolve(result)
                        }
                        return@runOnUiQueueThread
                    }
                    promise.resolve(service.handle(command, JSONObject(data)).toString())
                }
            } catch (_: Exception) {
                promise.reject("player", "Player unavailable")
            }
        }
    }
}
