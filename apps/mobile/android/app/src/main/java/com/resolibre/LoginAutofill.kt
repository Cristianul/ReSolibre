package com.resolibre

import android.view.View
import android.view.ViewTreeObserver
import android.widget.EditText
import java.lang.ref.WeakReference

/** Let Android handle initial focus. Refresh suggestions when re-entering the same login form. */
internal class LoginAutofill(private val request: (View) -> Unit) :
    ViewTreeObserver.OnGlobalFocusChangeListener {
    private var lastLogin = WeakReference<View>(null)
    private var leftLogin = false

    /** React may briefly clear focus between editors, so only field changes count. */
    override fun onGlobalFocusChanged(previous: View?, current: View?) {
        if (current !is EditText) return

        val hints = current.autofillHints.orEmpty()
        if (View.AUTOFILL_HINT_USERNAME !in hints && View.AUTOFILL_HINT_PASSWORD !in hints) {
            leftLogin = true
            return
        }

        val returning = leftLogin && lastLogin.get()?.isAttachedToWindow == true
        lastLogin = WeakReference(current)
        leftLogin = false
        if (!returning) return

        // Wait for the keyboard to switch from URL input. Ignore taps that have since moved on.
        current.post {
            if (current.isAttachedToWindow && current.isFocused && current.hasWindowFocus() &&
                current.isEnabled && current.isImportantForAutofill
            ) {
                request(current)
            }
        }
    }
}
