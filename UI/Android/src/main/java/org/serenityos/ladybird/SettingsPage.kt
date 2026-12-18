/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

package org.serenityos.ladybird

import android.annotation.SuppressLint
import android.app.Activity
import android.app.Dialog
import android.graphics.Typeface
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.isVisible
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.materialswitch.MaterialSwitch

/**
 * A page of settings that fills the screen, as the history does: a bar with the page's title and a way back, and rows
 * under section headers. A switch changes where it is. The page makes its rows again from [build] when it refreshes,
 * such as after a page or a choice that it opened has closed, so they show what the settings are now.
 */
class SettingsPage(
    private val activity: Activity,
    isNight: Boolean,
    title: String,
    private val emptyText: String? = null,
    private val build: Builder.() -> Unit,
) {
    sealed class Item {
        class Header(val text: String) : Item()
        class Link(val icon: Int?, val title: String, val summary: String?, val onClick: () -> Unit) : Item()
        class Toggle(val icon: Int?, val title: String, val summary: String?, val checked: Boolean, val onToggle: (Boolean) -> Unit) : Item()
        class Note(val text: String) : Item()
    }

    class Builder {
        val items = mutableListOf<Item>()
        fun header(text: String) = items.add(Item.Header(text))
        fun link(icon: Int?, title: String, summary: String? = null, onClick: () -> Unit) = items.add(Item.Link(icon, title, summary, onClick))
        fun toggle(icon: Int?, title: String, summary: String? = null, checked: Boolean, onToggle: (Boolean) -> Unit) =
            items.add(Item.Toggle(icon, title, summary, checked, onToggle))
        fun note(text: String) = items.add(Item.Note(text))
    }

    val dialog = Dialog(activity, R.style.Theme_Ladybird_FullScreenDialog)
    private val adapter = SettingsRowsAdapter(activity)
    private val empty: TextView

    init {
        dialog.setContentView(R.layout.dialog_list_screen)
        dialog.window?.let {
            WindowCompat.setDecorFitsSystemWindows(it, false)
            WindowCompat.getInsetsController(it, it.decorView).apply {
                isAppearanceLightStatusBars = !isNight
                isAppearanceLightNavigationBars = !isNight
            }
        }
        ViewCompat.setOnApplyWindowInsetsListener(dialog.findViewById(R.id.list_screen_root)) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.ime())
            v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            WindowInsetsCompat.CONSUMED
        }
        dialog.findViewById<TextView>(R.id.list_title).text = title
        dialog.findViewById<View>(R.id.list_back).setOnClickListener { dialog.dismiss() }
        dialog.findViewById<View>(R.id.list_search).isVisible = false
        dialog.findViewById<View>(R.id.list_action).isVisible = false
        empty = dialog.findViewById(R.id.list_empty)
        empty.text = emptyText
        dialog.findViewById<RecyclerView>(R.id.list_recycler).apply {
            layoutManager = LinearLayoutManager(activity)
            adapter = this@SettingsPage.adapter
        }
        refresh()
    }

    fun refresh() {
        adapter.show(Builder().apply(build).items)
        empty.isVisible = emptyText != null && adapter.itemCount == 0
    }

    companion object {
        /** The rows alone, for a dialog, and what makes them again from [build]. */
        fun rows(activity: Activity, build: Builder.() -> Unit): Pair<RecyclerView, () -> Unit> {
            val adapter = SettingsRowsAdapter(activity)
            val view = RecyclerView(activity).apply {
                layoutManager = LinearLayoutManager(activity)
                this.adapter = adapter
            }
            val refresh = { adapter.show(Builder().apply(build).items) }
            refresh()
            return view to refresh
        }
    }
}

/** The rows of a settings page: section headers, rows that open something, rows with a switch, and notes. */
private class SettingsRowsAdapter(private val activity: Activity) : RecyclerView.Adapter<RecyclerView.ViewHolder>() {
    private var items = listOf<SettingsPage.Item>()

    @SuppressLint("NotifyDataSetChanged")
    fun show(newItems: List<SettingsPage.Item>) {
        items = newItems
        notifyDataSetChanged()
    }

    private fun dp(value: Int) = (value * activity.resources.displayMetrics.density).toInt()

    override fun getItemCount() = items.size

    override fun getItemViewType(position: Int) = when (items[position]) {
        is SettingsPage.Item.Header -> 0
        is SettingsPage.Item.Link -> 1
        is SettingsPage.Item.Toggle -> 2
        is SettingsPage.Item.Note -> 3
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
        val context = parent.context
        val view = when (viewType) {
            0 -> TextView(context).apply {
                setTextAppearance(R.style.TextAppearance_Ladybird_Emphasis)
                setTextColor(context.getColor(R.color.accent))
                textSize = 13f
                typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
                setPadding(dp(16), dp(20), dp(16), dp(6))
            }
            3 -> TextView(context).apply {
                setTextAppearance(R.style.TextAppearance_Ladybird_Muted)
                setPadding(dp(56), dp(4), dp(16), dp(8))
            }
            else -> LayoutInflater.from(context).inflate(R.layout.item_settings, parent, false).also { row ->
                if (viewType == 2) {
                    (row as LinearLayout).addView(MaterialSwitch(context).apply {
                        id = R.id.settings_item_switch
                        thumbTintList = context.resources.getColorStateList(R.color.settings_switch_thumb, null)
                        trackTintList = context.resources.getColorStateList(R.color.settings_switch_track, null)
                        trackDecorationTintList = context.resources.getColorStateList(R.color.settings_switch_outline, null)
                        // The row takes the tap, so that all of it turns the setting on and off.
                        isClickable = false
                        isFocusable = false
                        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { marginStart = dp(12) }
                    })
                }
            }
        }
        view.layoutParams = RecyclerView.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        return object : RecyclerView.ViewHolder(view) {}
    }

    override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
        val view = holder.itemView
        when (val item = items[position]) {
            is SettingsPage.Item.Header -> (view as TextView).text = item.text
            is SettingsPage.Item.Note -> (view as TextView).text = item.text
            is SettingsPage.Item.Link -> {
                bindRow(view, item.icon, item.title, item.summary)
                view.setOnClickListener { item.onClick() }
            }
            is SettingsPage.Item.Toggle -> {
                bindRow(view, item.icon, item.title, item.summary)
                val switch = view.findViewById<MaterialSwitch>(R.id.settings_item_switch)
                switch.isChecked = item.checked
                view.contentDescription = "${item.title}, ${view.context.getString(if (item.checked) R.string.on else R.string.off)}"
                view.setOnClickListener {
                    switch.isChecked = !switch.isChecked
                    item.onToggle(switch.isChecked)
                }
            }
        }
    }

    private fun bindRow(view: View, icon: Int?, title: String, summary: String?) {
        view.findViewById<ImageView>(R.id.settings_item_icon).apply {
            // Rows without an icon line up with the text of those with one.
            visibility = if (icon != null) View.VISIBLE else View.INVISIBLE
            icon?.let { setImageResource(it) }
        }
        view.findViewById<TextView>(R.id.settings_item_title).text = title
        view.findViewById<TextView>(R.id.settings_item_summary).apply {
            isVisible = summary != null
            text = summary
        }
    }
}
