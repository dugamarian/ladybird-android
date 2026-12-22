/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The user's key for the Gemini API, encrypted with a key of the Android Keystore, which never leaves the device. The
 * app has no backups, and a copy of the preferences couldn't be opened elsewhere anyway.
 */
internal class SummaryKeys(context: Context) {
    private val preferences = context.getSharedPreferences("summary_key", Context.MODE_PRIVATE)

    private companion object {
        const val ALIAS = "ladybird-summary-key"
        const val IV_LENGTH = 12
        const val TAG_BITS = 128
    }

    private fun keyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun key(): SecretKey = keyStore().getKey(ALIAS, null) as SecretKey? ?: KeyGenerator
        .getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        .apply {
            init(
                KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build()
            )
        }
        .generateKey()

    val exists get() = preferences.contains("gemini")

    /** The key, or null if there's none or the Keystore lost the key that opens it. */
    fun load(): String? {
        val stored = preferences.getString("gemini", null) ?: return null
        return runCatching {
            val data = Base64.decode(stored, Base64.NO_WRAP)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(TAG_BITS, data, 0, IV_LENGTH))
            String(cipher.doFinal(data, IV_LENGTH, data.size - IV_LENGTH), Charsets.UTF_8)
        }.getOrNull()
    }

    fun save(apiKey: String): Boolean = runCatching {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        check(cipher.iv.size == IV_LENGTH)
        val data = cipher.iv + cipher.doFinal(apiKey.toByteArray())
        preferences.edit().putString("gemini", Base64.encodeToString(data, Base64.NO_WRAP)).commit()
    }.getOrDefault(false)

    fun clear() {
        preferences.edit().remove("gemini").apply()
    }
}
