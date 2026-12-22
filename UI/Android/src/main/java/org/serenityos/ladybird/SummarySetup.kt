/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.DialogInterface
import android.text.InputType
import android.view.View
import android.view.WindowManager
import android.widget.EditText
import android.widget.LinearLayout
import androidx.appcompat.app.AppCompatActivity
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import com.google.android.material.dialog.MaterialAlertDialogBuilder

/** What summaries need of the user first: a key for the Gemini API, or the model on the device. */
internal class SummarySetup(private val activity: AppCompatActivity, private val openInNewTab: (String) -> Unit) {
    private val model = SummaryModel(activity)
    private val keys = SummaryKeys(activity)

    val key get() = keys.load()
    val hasKey get() = keys.exists
    val hasModel get() = model.model.exists()
    /** Whether there's any of the model on the device, such as part of a download. */
    val hasModelFiles get() = model.started

    private fun dialog() = MaterialAlertDialogBuilder(activity)

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density).toInt()

    /** Asks for a key of the Gemini API, saying what Google gets, and does [then] once there's one. */
    fun askKey(then: () -> Unit) {
        val field = EditText(activity).apply {
            hint = activity.getString(R.string.summary_key_hint)
            isSingleLine = true
            // Neither suggestions nor the keyboard's dictionary should learn it.
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        }
        val container = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(8), dp(20), 0)
            addView(field)
        }
        val dialog = dialog().setTitle(R.string.summary_key_title)
            .setMessage(R.string.summary_key_message)
            .setView(container)
            .setPositiveButton(R.string.save, null)
            .setNegativeButton(android.R.string.cancel, null)
            .setNeutralButton(R.string.summary_get_key) { _, _ -> openInNewTab("https://aistudio.google.com/apikey") }
            .create()
        // A key that can't be one keeps the dialog open, to be put right.
        dialog.setOnShowListener {
            dialog.getButton(DialogInterface.BUTTON_POSITIVE).setOnClickListener {
                val key = field.text.toString().trim()
                // Google has more than one form of key, so only what no key or HTTP header can hold is refused.
                if (!Regex("[!-~]{20,}").matches(key)) {
                    field.error = activity.getString(R.string.summary_key_invalid)
                    return@setOnClickListener
                }
                if (!keys.save(key)) {
                    field.error = activity.getString(R.string.summary_key_unsaved)
                    return@setOnClickListener
                }
                dialog.dismiss()
                then()
            }
        }
        dialog.show()
    }

    fun removeKey() = keys.clear()

    /** Downloads the model for summaries on the device if the user agrees, and then does [then]. */
    fun installModel(then: () -> Unit) {
        dialog().setTitle(R.string.summary_engine_device)
            .setMessage(R.string.summary_setup)
            .setPositiveButton(R.string.download) { _, _ -> Operation(SummaryService.INSTALL, then).start() }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    fun removeModel() {
        dialog().setMessage(R.string.summary_remove_question)
            .setPositiveButton(R.string.delete) { _, _ -> Operation(SummaryService.REMOVE) {}.start() }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    /** A download or removal of the model, which the user waits for. */
    private inner class Operation(command: Int, private val then: () -> Unit) : DefaultLifecycleObserver {
        private val progress = dialog().setMessage(R.string.summary_preparing)
            .setNegativeButton(R.string.stop, null)
            .setCancelable(false)
            .create()
        private val request = SummaryRequest(activity, command) { update ->
            when (update) {
                is SummaryRequest.Update.Status -> progress.setMessage(update.text)
                is SummaryRequest.Update.Failed -> {
                    progress.dismiss()
                    dialog().setMessage(update.reason).setPositiveButton(R.string.close, null).show()
                }
                else -> {
                    progress.dismiss()
                    then()
                }
            }
        }

        fun start() {
            activity.lifecycle.addObserver(this)
            progress.setOnDismissListener {
                activity.lifecycle.removeObserver(this)
                request.cancel()
            }
            progress.show()
            progress.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            request.start()
        }

        override fun onDestroy(owner: LifecycleOwner) = progress.dismiss()
    }
}
