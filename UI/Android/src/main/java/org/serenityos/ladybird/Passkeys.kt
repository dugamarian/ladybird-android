/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.app.Activity
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.CancellationSignal
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import android.util.Log
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * What the engine's built-in passkey authenticator needs from Android. The engine (in the Hub process) holds the
 * passkeys while the app runs and gives all of them to keep after each change. They are kept in a file encrypted with
 * a key of the Android Keystore, which never leaves the Keystore (in the phone's secure hardware where it has some),
 * so a copy of the file is no use anywhere else. Before each passkey is made or used, the user confirms with their
 * fingerprint, face or screen lock.
 */
object Passkeys {
    private const val TAG = "LadybirdPasskeys"
    private const val KEY_ALIAS = "ladybird-passkeys"
    private const val FILE_NAME = "passkeys.bin"
    private const val FORMAT_VERSION: Byte = 1
    private const val IV_LENGTH = 12
    private const val TAG_BITS = 128
    private const val AUTHENTICATORS = BiometricManager.Authenticators.BIOMETRIC_STRONG or BiometricManager.Authenticators.DEVICE_CREDENTIAL

    private fun file(activity: Activity) = File(activity.filesDir, FILE_NAME)

    private fun keyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun existingKey(): SecretKey? = keyStore().getKey(KEY_ALIAS, null) as SecretKey?

    private fun newKey(): SecretKey {
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return generator.generateKey()
    }

    /** Whether the user can confirm it's them: the phone has a screen lock (and maybe a fingerprint or face). */
    fun canVerifyUser(activity: Activity): Boolean = runCatching {
        activity.getSystemService(BiometricManager::class.java)?.canAuthenticate(AUTHENTICATORS) == BiometricManager.BIOMETRIC_SUCCESS
    }.getOrDefault(false)

    /**
     * The passkeys as the engine's JSON, an empty list if there are none yet, or null if they couldn't be read now.
     * A file that no key of this app can open any more (the Keystore lost its key) is set aside, as it never will be.
     */
    fun load(activity: Activity): ByteArray? {
        val file = file(activity)
        if (!file.exists())
            return "[]".toByteArray()
        return try {
            val key = existingKey()
            if (key == null) {
                Log.w(TAG, "The key for the passkeys is gone; setting the file aside")
                file.renameTo(File(activity.filesDir, "$FILE_NAME.unreadable"))
                return "[]".toByteArray()
            }
            val data = AtomicFile(file).readFully()
            if (data.size < 1 + IV_LENGTH || data[0] != FORMAT_VERSION)
                return null
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, data, 1, IV_LENGTH))
            cipher.doFinal(data, 1 + IV_LENGTH, data.size - 1 - IV_LENGTH)
        } catch (e: Exception) {
            Log.w(TAG, "Could not read the passkeys: $e")
            null
        }
    }

    fun save(activity: Activity, json: ByteArray) {
        val atomicFile = AtomicFile(file(activity))
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, existingKey() ?: newKey())
            val iv = cipher.iv
            check(iv.size == IV_LENGTH)
            val encrypted = cipher.doFinal(json)
            val stream = atomicFile.startWrite()
            try {
                stream.write(byteArrayOf(FORMAT_VERSION))
                stream.write(iv)
                stream.write(encrypted)
                atomicFile.finishWrite(stream)
            } catch (e: Exception) {
                atomicFile.failWrite(stream)
                throw e
            }
        } catch (e: Exception) {
            Log.w(TAG, "Could not save the passkeys: $e")
        }
    }

    private var openVerification: Pair<Long, CancellationSignal>? = null

    /**
     * Asks the user to confirm it's them for the action, which completes "Ladybird wants to …" (such as "sign in to
     * example.com with a passkey"). The answer comes on the main thread.
     */
    fun verifyUser(activity: Activity, verificationId: Long, action: String, onResult: (Boolean) -> Unit) {
        val cancellation = CancellationSignal()
        openVerification?.second?.cancel()
        openVerification = verificationId to cancellation
        val finish = { verified: Boolean ->
            if (openVerification?.first == verificationId) {
                openVerification = null
                onResult(verified)
            }
        }
        try {
            BiometricPrompt.Builder(activity)
                .setTitle(action.replaceFirstChar { it.uppercase() })
                .setDescription("Confirm it's you to let Vedalia ${action}.")
                .setAllowedAuthenticators(AUTHENTICATORS)
                .setConfirmationRequired(false)
                .build()
                .authenticate(cancellation, activity.mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = finish(true)
                    override fun onAuthenticationError(errorCode: Int, errString: CharSequence) = finish(false)
                })
        } catch (e: Exception) {
            Log.w(TAG, "Could not ask the user to confirm: $e")
            finish(false)
        }
    }

    /** Takes the prompt away. The engine already counts the verification as failed, so no answer is sent. */
    fun cancelVerification(verificationId: Long) {
        val (id, cancellation) = openVerification ?: return
        if (id != verificationId)
            return
        openVerification = null
        cancellation.cancel()
    }
}
