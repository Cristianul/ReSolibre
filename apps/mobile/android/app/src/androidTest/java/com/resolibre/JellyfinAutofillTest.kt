package com.resolibre

import android.content.Intent
import android.os.SystemClock
import android.text.method.PasswordTransformationMethod
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.autofill.AutofillValue
import android.widget.EditText
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Test

/** Check the Android fields seen by password managers without opening a vault or submitting a login. */
class JellyfinAutofillTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    /** Find a visible React Native control by its accessibility label on the UI thread. */
    private fun find(view: View, label: String): View? {
        if (!view.isShown) return null
        if (view.contentDescription?.toString() == label) return view
        if (view is ViewGroup) {
            for (index in 0 until view.childCount) {
                val match = find(view.getChildAt(index), label)
                if (match != null) return match
            }
        }
        return null
    }

    /** Wait for the asynchronous React render before using a control. */
    private fun awaitView(root: View, label: String): View {
        val deadline = SystemClock.uptimeMillis() + 10000
        while (SystemClock.uptimeMillis() < deadline) {
            var result: View? = null
            instrumentation.runOnMainSync { result = find(root, label) }
            result?.let { return it }
            SystemClock.sleep(100)
        }
        error("Missing control: $label")
    }

    /** Use a real touch to focus the field as a user would. */
    private fun tap(view: View) {
        val point = IntArray(2)
        instrumentation.runOnMainSync {
            view.getLocationOnScreen(point)
            point[0] += view.width / 2
            point[1] += view.height / 2
        }
        val start = SystemClock.uptimeMillis()
        for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
            val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action,
                point[0].toFloat(), point[1].toFloat(), 0)
            instrumentation.sendPointerSync(event)
            event.recycle()
        }
        instrumentation.waitForIdleSync()
    }

    /** Verify native hints, focus, password masking and paired fill with synthetic values. */
    @Test
    fun onlyLoginFieldsAcceptCredentials() {
        val context = instrumentation.targetContext
        val intent = Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        val activity = instrumentation.startActivitySync(intent)
        try {
            val root = activity.window.decorView
            tap(awaitView(root, "Jellyfin"))
            val address = awaitView(root, "Server address") as EditText
            val user = awaitView(root, "Username") as EditText
            val password = awaitView(root, "Password") as EditText
            val refreshes = mutableListOf<View>()
            val observer = LoginAutofill { refreshes.add(it) }
            instrumentation.runOnMainSync {
                root.viewTreeObserver.addOnGlobalFocusChangeListener(observer)
            }
            tap(user)
            tap(address)
            tap(user)
            tap(password)
            tap(address)
            tap(password)
            tap(user)
            instrumentation.runOnMainSync {
                root.viewTreeObserver.removeOnGlobalFocusChangeListener(observer)
                check(refreshes == listOf(user, password))
            }
            instrumentation.runOnMainSync {
                check(!address.isImportantForAutofill && address.autofillHints.isNullOrEmpty())
                check(user.isFocused && user.autofillId != password.autofillId)
                check(user.autofillHints?.singleOrNull() == View.AUTOFILL_HINT_USERNAME)

                // Android may append passwordAuto. Kekkagi checks for the explicit password role.
                val hints = password.autofillHints.orEmpty()
                check(View.AUTOFILL_HINT_PASSWORD in hints)
                check(hints.all { it == View.AUTOFILL_HINT_PASSWORD || it == "passwordAuto" })
                for (field in listOf(user, password)) {
                    check(field.isImportantForAutofill && field.autofillType == View.AUTOFILL_TYPE_TEXT)
                }
                check(password.transformationMethod is PasswordTransformationMethod)
                user.autofill(AutofillValue.forText("listener"))
                password.autofill(AutofillValue.forText("fixture"))
            }
            instrumentation.waitForIdleSync()
            instrumentation.runOnMainSync {
                check(user.text.toString() == "listener" && password.text.toString() == "fixture")
                check(address.text.isEmpty())
            }
        } finally {
            instrumentation.runOnMainSync { activity.finish() }
        }
    }
}
