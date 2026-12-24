package com.resolibre

import android.view.autofill.AutofillManager
import com.facebook.react.ReactActivity
import com.facebook.react.ReactActivityDelegate
import com.facebook.react.defaults.DefaultReactActivityDelegate

class MainActivity : ReactActivity() {

    private val loginAutofill = LoginAutofill { field ->
        val manager = getSystemService(AutofillManager::class.java)
        if (manager?.isEnabled == true) manager.requestAutofill(field)
    }

    /** Observe native editor focus only while the player is visible. */
    override fun onStart() {
        super.onStart()
        window.decorView.viewTreeObserver.addOnGlobalFocusChangeListener(loginAutofill)
    }

    /** Stop listening before the activity releases its window. */
    override fun onStop() {
        window.decorView.viewTreeObserver.removeOnGlobalFocusChangeListener(loginAutofill)
        super.onStop()
    }

    /**
     * Returns the name of the main component registered from JavaScript. This is used to schedule
     * rendering of the component.
     */
    override fun getMainComponentName(): String = "ReSolibre"

    /** Returns the instance of the [ReactActivityDelegate]. */
    override fun createReactActivityDelegate(): ReactActivityDelegate =
        DefaultReactActivityDelegate(this, mainComponentName)
}
