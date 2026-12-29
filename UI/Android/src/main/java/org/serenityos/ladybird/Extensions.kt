/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.content.Context
import android.graphics.Bitmap
import android.util.TypedValue
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.TextView
import com.google.android.material.bottomsheet.BottomSheetBehavior
import com.google.android.material.bottomsheet.BottomSheetDialog

/** An extension, as the Hub last told of its toolbar button: what it shows for any tab. */
class ExtensionButton(
    val id: String,
    val name: String,
    val badge: String,
    val enabled: Boolean,
    val hasOptionsPage: Boolean,
    val runsInIncognito: Boolean,
    val icon: Bitmap?,
)

/**
 * The popup of an extension's button: a page of the extension in a sheet over the tab that it was opened for. The Hub
 * made its view and says when its page is ready to be seen and how big it wants to be; the sheet takes the width of the
 * screen and as much of the height as the page wants, up to most of the screen.
 */
class ExtensionPopup(
    context: Context,
    val viewId: Long,
    extensionName: String,
    isPrivate: Boolean,
    height: Int,
    private val onDismissed: (ExtensionPopup) -> Unit,
) {
    private val density = context.resources.displayMetrics.density
    private val maximumHeight = (context.resources.displayMetrics.heightPixels * 0.75f).toInt()
    private val dialog = BottomSheetDialog(context)
    private val webView = WebView(context)
    private var dismissed = false

    init {
        val padding = (16 * density).toInt()
        val header = TextView(context).apply {
            text = extensionName
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            setPadding(padding, padding, padding, padding / 2)
        }
        val content = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            addView(header, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(webView, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, pageHeight(height)))
        }
        webView.client = PopupClient()
        webView.isIncognito = isPrivate
        webView.presize(context.resources.displayMetrics.widthPixels, pageHeight(height))
        webView.initialize(isPrivate, viewId)
        webView.impl.setVisible(true)
        dialog.setContentView(content)
        // The sheet is a window of its own, which names the incognito page's site.
        if (isPrivate)
            dialog.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        dialog.behavior.state = BottomSheetBehavior.STATE_EXPANDED
        dialog.behavior.skipCollapsed = true
        // NB: The sheet takes a drag on the page as one of its own, which would close it as the user scrolls the popup.
        dialog.behavior.isDraggable = false
        dialog.setOnDismissListener { finish() }
    }

    private fun pageHeight(height: Int) = (height * density).toInt().coerceIn((120 * density).toInt(), maximumHeight)

    /** The page asks for another height, in CSS pixels. The sheet keeps the width of the screen. */
    fun resize(height: Int) {
        val params = webView.layoutParams ?: return
        params.height = pageHeight(height)
        webView.layoutParams = params
    }

    fun show() {
        if (!dismissed)
            dialog.show()
    }

    fun dismiss() {
        if (dialog.isShowing)
            dialog.dismiss()
        else
            finish()
    }

    private fun finish() {
        if (dismissed)
            return
        dismissed = true
        webView.dispose()
        onDismissed(this)
    }

    /** The popup's page asks for little: it closes itself, and other requests of a tab go unanswered. */
    private inner class PopupClient : WebViewClient {
        override fun onLoadStart(url: String, isRedirect: Boolean) {}
        override fun onLoadFinish(url: String, isErrorPage: Boolean) {}
        override fun onUrlChange(url: String) {}
        override fun onTitleChange(title: String) {}
        override fun onFaviconChange(favicon: Bitmap) {}
        override fun onNavigationButtonsStateChanged(back: Boolean, forward: Boolean) {}
        override fun onThemeColorChange(color: Int) {}
        override fun onPageBackgroundColorChange(color: Int) {}
        override fun onTopBarColorChange(color: Int) {}
        override fun onAddressBarVisibilityChange(visible: Boolean) {}
        override fun onPullToRefresh(progress: Float) {}
        override fun onPullToRefreshEnd(refresh: Boolean) {}
        override fun onNewWebView(activate: Boolean, pageIndex: Long): String? = null
        override fun onCloseRequested() = dismiss()
        override fun onActivateRequested() {}
        override fun onContextMenu(kind: Int, url: String?, x: Int, y: Int, hasImage: Boolean) {}
        override fun onRequestAlert(message: String) {}
        override fun onRequestConfirm(message: String) {}
        override fun onRequestPrompt(message: String, default: String) {}
        override fun onRequestSelectDropdown(labels: Array<String>, ids: IntArray, enabled: BooleanArray, selectedIndex: Int) {}
        override fun onRequestFilePicker(pickerId: Long, types: Array<String>, multiple: Boolean) {}
        override fun onRequestColorPicker(pickerId: Long, color: Int) {}
        override fun onRequestDatePicker(pickerId: Long, type: String, value: String, minimum: String, maximum: String) {}
        override fun onWithdrawColorPicker() {}
        override fun onWithdrawDatePicker() {}
        override fun onRequestPermission(answerId: Long, permission: Int, origin: String, systemDenied: Boolean) {}
        override fun onCancelPermissionPrompt() {}
        override fun onRequestPasskeyChoice(answerId: Long, kind: Int, rpId: String, options: Array<String>) {}
        override fun onDismissPasskeyPrompt() {}
        override fun onWebContentCrashed() = dismiss()
        override fun onDiscardRequested() {}
        override fun onFindInPageResult(currentIndex: Int, totalMatches: Int) {}
        override fun onFullscreenWindow(enter: Boolean) {}
        override fun onFullScreenshot(requestId: Long, path: String?) {}
        override fun onSearchText(text: String) {}
        override fun onPageContent(requestId: Long, url: String?, manifestUrl: String?, title: String?, html: String?) {}
        override fun onTranslationStateChange(state: Tab.TranslationState) {}
    }
}
