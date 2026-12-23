package com.resolibre

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Private service adapter. Only the native pairing worker may call these blocking operations. */
@androidx.annotation.Keep
internal class DeviceVault(context: Context) {
    private val prefs =
        context.applicationContext.getSharedPreferences("trusted-devices", Context.MODE_PRIVATE)
    private val alias = "ReSolibre.devices.v1"

    /** Only create a wrapping key for new writes. A missing key never authenticates old data. */
    private fun key(create: Boolean): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing = store.getKey(alias, null)
        if (existing is SecretKey) return existing
        check(create)
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val params =
            KeyGenParameterSpec.Builder(
                    alias,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        generator.init(params)
        return generator.generateKey()
    }

    /** Empty means unpaired. Null signals inaccessible or damaged storage. */
    fun readDevices(): String? =
        runCatching {
                val stored = prefs.getString("peers", null) ?: return ""
                require(stored.length <= 1024)
                val bytes = Base64.decode(stored, Base64.NO_WRAP)
                require(bytes.size in 29..540)
                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                cipher.init(Cipher.DECRYPT_MODE, key(false), GCMParameterSpec(128, bytes, 0, 12))
                cipher.doFinal(bytes, 12, bytes.size - 12).toString(Charsets.US_ASCII)
            }
            .getOrNull()

    /** Encrypt the complete snapshot with a fresh provider-generated IV and commit together. */
    fun writeDevices(value: String): Boolean =
        runCatching {
                require(value.length in 1..512)
                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                cipher.init(Cipher.ENCRYPT_MODE, key(true))
                val encoded = cipher.iv + cipher.doFinal(value.toByteArray(Charsets.US_ASCII))
                prefs
                    .edit()
                    .putString("peers", Base64.encodeToString(encoded, Base64.NO_WRAP))
                    .commit()
            }
            .getOrDefault(false)
}
