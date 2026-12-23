package com.resolibre

import android.app.Application
import com.facebook.react.PackageList
import com.facebook.react.ReactApplication
import com.facebook.react.ReactHost
import com.facebook.react.ReactNativeApplicationEntryPoint.loadReactNative
import com.facebook.react.defaults.DefaultReactHost.getDefaultReactHost

class MainApplication : Application(), ReactApplication {

    override val reactHost: ReactHost by lazy {
        getDefaultReactHost(
            context = applicationContext,
            useDevSupport = false,
            packageList = PackageList(this).packages.apply { add(PlaybackPackage()) },
        )
    }

    /** Initialize the React Native runtime once per process. */
    override fun onCreate() {
        super.onCreate()
        loadReactNative(this)
    }
}
