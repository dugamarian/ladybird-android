package org.serenityos.ladybird

import android.content.Intent
import android.graphics.Color
import android.graphics.Rect
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.os.SystemClock
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import androidx.core.view.WindowCompat
import androidx.test.core.app.ActivityScenario
import androidx.test.espresso.Espresso.onView
import androidx.test.espresso.NoMatchingRootException
import androidx.test.espresso.NoMatchingViewException
import androidx.test.espresso.action.GeneralLocation
import androidx.test.espresso.action.GeneralSwipeAction
import androidx.test.espresso.action.Press
import androidx.test.espresso.action.Swipe
import androidx.test.espresso.action.ViewActions.click
import androidx.test.espresso.action.ViewActions.replaceText
import androidx.test.espresso.action.ViewActions.scrollTo
import androidx.test.espresso.action.ViewActions.swipeDown
import androidx.test.espresso.assertion.ViewAssertions.doesNotExist
import androidx.test.espresso.assertion.ViewAssertions.matches
import androidx.test.espresso.matcher.RootMatchers.isDialog
import androidx.test.espresso.matcher.ViewMatchers.Visibility.GONE
import androidx.test.espresso.matcher.ViewMatchers.isDisplayed
import androidx.test.espresso.matcher.ViewMatchers.withEffectiveVisibility
import androidx.test.espresso.matcher.ViewMatchers.withId
import androidx.test.espresso.matcher.ViewMatchers.withText
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.LargeTest
import androidx.test.platform.app.InstrumentationRegistry
import java.io.Closeable
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.math.abs
import org.hamcrest.Matchers.allOf
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Starts the app on a device or emulator and loads a page in it, which takes every process of the browser: the Hub, the
 * WebContent renderer, RequestServer for the network, the GPU process for painting, and LibJS.
 *
 * The page comes from a server in the test itself, on the device's loopback address, so it doesn't need the internet.
 */
@RunWith(AndroidJUnit4::class)
@LargeTest
class SmokeTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    @Test
    fun hasTheAppsOwnId() {
        assertEquals("org.unllock.ladybird", instrumentation.targetContext.packageName)
    }

    @Test
    fun showsThePageArea() {
        ActivityScenario.launch(LadybirdActivity::class.java).use {
            onView(withId(R.id.web_container)).check(matches(isDisplayed()))
        }
    }

    @Test
    fun newTabShowsFavoritesAndSuggestsHistoryOnlyWhileTyping() {
        val context = instrumentation.targetContext
        val store = BrowserStore(context)
        val favorite = "https://favorite.example.test/"
        val visited = "https://visited.example.test/"
        val suggestFavorites = store.suggestFavorites
        store.addFavorite(favorite, "Saved site")
        store.recordVisit(visited, "Visited page")
        try {
            store.suggestFavorites = true
            assertTrue(store.suggestions("saved", 6, isIncognito = true).none { it.url == favorite })
            val intent = Intent(IncognitoTabs.ACTION_NEW_TAB).setClass(context, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use {
                dismissDefaultBrowserPrompt()
                fun checkFavorites() {
                    onView(withId(R.id.suggestions)).check(matches(withEffectiveVisibility(GONE)))
                    onView(withText("Saved site")).perform(scrollTo()).check(matches(isDisplayed()))
                }
                checkFavorites()
                onView(withText("Visited page")).check(doesNotExist())
                val favoriteSuggestion = allOf(withId(R.id.suggestion_title), withText("Saved site"))
                onView(withId(R.id.url_field)).perform(replaceText("saved"))
                onView(favoriteSuggestion).check(matches(isDisplayed()))
                store.suggestFavorites = false
                onView(withId(R.id.url_field)).perform(replaceText("favorite.ex"))
                onView(favoriteSuggestion).check(doesNotExist())
                onView(withId(R.id.url_field)).perform(replaceText("visited.ex"))
                onView(withText("Visited page")).check(matches(isDisplayed()))
                onView(withId(R.id.clear_button)).perform(click())
                checkFavorites()
            }
        } finally {
            val updated = BrowserStore(context)
            updated.suggestFavorites = suggestFavorites
            updated.removeFavorite(favorite)
            updated.history.find { it.url == visited }?.let { updated.removeHistory(it) }
        }
    }

    @Test
    fun readsRenderedArticleWhenTheHtmlExceedsTheTransferLimit() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "article"))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                assertTrue(server.scriptRan.await(LOAD_TIMEOUT_SECONDS, TimeUnit.SECONDS))
                dismissDefaultBrowserPrompt()
                val received = CountDownLatch(2)
                var html: String? = null
                var text: String? = null
                scenario.onActivity { activity ->
                    val view = activity.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                    val tab = view.client as Tab
                    tab.requestPageContent { html = it?.body; received.countDown() }
                    tab.requestPageContent(renderedText = true) { text = it?.body; received.countDown() }
                }
                assertTrue(received.await(LOAD_TIMEOUT_SECONDS, TimeUnit.SECONDS))
                assertEquals("", html)
                assertEquals("Visible result: p < 0.01", text?.trim())
            }
        }
    }

    @Test
    fun addressBarReloadsThePageAndOpensItsSummary() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use {
                assertTrue(server.scriptRan.await(LOAD_TIMEOUT_SECONDS, TimeUnit.SECONDS))
                dismissDefaultBrowserPrompt()

                server.reportedSum = null
                onView(withId(R.id.reload_button)).perform(click())
                assertTrue("The page did not run again", waitUntil(LOAD_TIMEOUT_SECONDS) { server.reportedSum == EXPECTED_SUM })

                onView(withId(R.id.summary_button)).perform(click())
                onView(withText(R.string.summary_title)).check(matches(isDisplayed()))
            }
        }
    }

    @Test
    fun loadsRunsAndPaintsAPage() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                assertTrue(
                    "The page didn't report that its script ran within $LOAD_TIMEOUT_SECONDS s",
                    server.scriptRan.await(LOAD_TIMEOUT_SECONDS, TimeUnit.SECONDS),
                )
                assertEquals(EXPECTED_SUM, server.reportedSum)
                dismissDefaultBrowserPrompt()

                val pageArea = visiblePageArea(scenario)
                assertTrue("The page area is empty", !pageArea.isEmpty)
                assertTrue(
                    "The page's color didn't show on the screen within $PAINT_TIMEOUT_SECONDS s",
                    waitUntil(PAINT_TIMEOUT_SECONDS) { pageColorCovers(pageArea) },
                )
            }
        }
    }

    @Test
    fun cookieBannersAndAdBlockingHaveSeparateSwitches() {
        val writes = mutableListOf<String>()
        val settings = EngineSettings({ "{}" }, { writes.add(it) })
        settings.setHideCookieBanners(true)
        assertTrue(settings.hideCookieBanners)
        assertFalse(settings.contentBlockingEnabled)
        assertEquals(1, writes.size)
        assertTrue(settings.builtInLists.getValue("easyListCookie"))

        // The cookie list alone must not replace the default ad and tracker lists.
        settings.setContentBlockingEnabled(true)
        settings.setHideCookieBanners(false)
        val saved = settings.json.toString()
        val restored = EngineSettings({ saved }, {})
        assertFalse(restored.hideCookieBanners)
        assertTrue(restored.contentBlockingEnabled)
        assertTrue(restored.builtInLists.getValue("easyList"))
        assertTrue(restored.builtInLists.getValue("easyPrivacy"))
    }

    @Test
    fun aSiteExceptionRestoresACookieBannerWithoutGivingConsent() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "cookies"))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use {
                dismissDefaultBrowserPrompt()
                fun toggleSiteFilter() {
                    onView(withId(R.id.security_icon)).perform(click())
                    onView(withText(R.string.hide_cookie_banners)).inRoot(isDialog()).perform(click())
                    onView(withText(android.R.string.ok)).inRoot(isDialog()).perform(click())
                }

                assertTrue("The cookie banner was visible", server.hidden.await(LOAD_TIMEOUT_SECONDS, TimeUnit.SECONDS))
                toggleSiteFilter()
                try {
                    assertTrue("The site exception did not restore the banner", server.visible.await(PAINT_TIMEOUT_SECONDS, TimeUnit.SECONDS))
                } finally {
                    toggleSiteFilter()
                }
                assertTrue("The banner was clicked or another control was hidden", !server.unexpectedConsent)
            }
        }
    }

    @Test
    fun slowVerticalDragOverHorizontalCarouselScrollsThePage() = checkCarousel("carousel")

    @Test
    fun swipeOverPassiveGalleryChangesSlideAndVerticalDragStillScrolls() = checkCarousel("gallery")

    @Test
    fun swipeClaimedByGalleryDoesNotAlsoScrollItsContainer() = checkCarousel("claimed")

    private fun checkCarousel(path: String) {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + path))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                dismissDefaultBrowserPrompt()
                val area = visiblePageArea(scenario)
                assertTrue("Carousel never painted", waitUntil(LOAD_TIMEOUT_SECONDS) { pageColorCovers(area) })
                val sideways = GeneralSwipeAction(Swipe.SLOW, GeneralLocation.CENTER, { view ->
                    val start = GeneralLocation.CENTER.calculateCoordinates(view)
                    floatArrayOf(start[0] - view.width * 0.35f, start[1] - view.width * 0.02f)
                }, Press.FINGER)
                onView(withId(R.id.web_container)).perform(sideways)
                assertTrue("The horizontal swipe did not advance $path", server.advanced.await(PAINT_TIMEOUT_SECONDS, TimeUnit.SECONDS))
                scenario.onActivity {
                    val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                    assertTrue("The horizontal swipe scrolled the page", page.isScrolledToTop)
                }

                val drag = GeneralSwipeAction(Swipe.SLOW, GeneralLocation.CENTER, { view ->
                    val start = GeneralLocation.CENTER.calculateCoordinates(view)
                    floatArrayOf(start[0] + view.width * 0.02f, start[1] - view.height * 0.3f)
                }, Press.FINGER)
                onView(withId(R.id.web_container)).perform(drag)
                assertTrue("The horizontal carousel captured the vertical drag", waitUntil(PAINT_TIMEOUT_SECONDS) {
                    var moved = false
                    scenario.onActivity {
                        val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                        moved = !page.isScrolledToTop
                    }
                    moved
                })
            }
        }
    }

    @Test
    fun liftingAtAnOlderTouchPositionDoesNotUndoAShortDrag() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "toolbar"))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                dismissDefaultBrowserPrompt()
                val area = visiblePageArea(scenario)
                assertTrue("The page never painted", waitUntil(LOAD_TIMEOUT_SECONDS) { pageColorCovers(area) })

                val down = SystemClock.uptimeMillis()
                fun touch(action: Int, slopsUp: Float) {
                    scenario.onActivity {
                        val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                        val y = page.height / 2f - slopsUp * ViewConfiguration.get(page.context).scaledTouchSlop
                        val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, page.width / 2f, y, 0)
                        try {
                            page.dispatchTouchEvent(event)
                        } finally {
                            event.recycle()
                        }
                    }
                }
                fun scrolled(): Boolean {
                    var moved = false
                    scenario.onActivity {
                        val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                        moved = !page.isScrolledToTop
                    }
                    return moved
                }

                touch(MotionEvent.ACTION_DOWN, 0f)
                touch(MotionEvent.ACTION_MOVE, 1.5f)
                assertTrue("The short drag did not move the page", waitUntil(PAINT_TIMEOUT_SECONDS, ::scrolled))
                // The page moved half a touch slop. Replaying a position one slop up would take it back to the top.
                Thread.sleep(100)
                touch(MotionEvent.ACTION_UP, 1f)
                Thread.sleep(500)
                assertTrue("The page jumped back on lift", scrolled())
            }
        }
    }

    @Test
    fun pulsingHeaderLetsThePageGoIdleBeforeAndAfterScrolling() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "pulse"))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                dismissDefaultBrowserPrompt()
                val area = visiblePageArea(scenario)
                assertTrue("The pulse test page never painted", waitUntil(LOAD_TIMEOUT_SECONDS) { pageColorCovers(area) })

                // Read the same counter as the FPS overlay. A still page should receive no new frames for a second.
                fun frames(atTop: Boolean): Long {
                    var count = 0L
                    scenario.onActivity {
                        val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                        if (page.isScrolledToTop == atTop) count = page.framesReceived
                    }
                    return count
                }

                fun expectIdle(atTop: Boolean, after: Long): Long {
                    var count = 0L
                    assertTrue("The page did not settle after painting", waitUntil(PAINT_TIMEOUT_SECONDS) {
                        count = frames(atTop)
                        if (count <= after) return@waitUntil false
                        Thread.sleep(1000)
                        frames(atTop) == count
                    })
                    return count
                }

                val before = expectIdle(atTop = true, after = 0L)
                onView(withId(R.id.web_container)).perform(swipeUp())
                expectIdle(atTop = false, after = before)
            }
        }
    }

    @Test
    fun addressBarFollowsScrollingUnlessThePageHasABottomBarOrFitsTheScreen() {
        val store = BrowserStore(instrumentation.targetContext)
        val wasPinned = store.keepAddressBarVisible
        try {
            store.keepAddressBarVisible = true
            checkAddressBarScrolling(store)
        } finally {
            store.keepAddressBarVisible = wasPinned
        }
    }

    private fun checkAddressBarScrolling(store: BrowserStore) {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "toolbar"))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                dismissDefaultBrowserPrompt()
                val area = visiblePageArea(scenario)
                assertTrue("The toolbar test page never painted", waitUntil(LOAD_TIMEOUT_SECONDS) { pageColorCovers(area) })

                val toolbarArea = Rect()
                var resized = false
                scenario.onActivity {
                    it.findViewById<View>(R.id.toolbar_container).getGlobalVisibleRect(toolbarArea)
                    val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                    assertEquals(area.height() + toolbarArea.height(), page.height)
                    // Even one layout at a different height can stretch the frame on screen.
                    page.addOnLayoutChangeListener { _, _, top, _, bottom, _, oldTop, _, oldBottom ->
                        if (bottom - top != oldBottom - oldTop)
                            resized = true
                    }
                }
                assertTrue(toolbarArea.height() > 0)

                fun expectToolbar(visibility: Int, atTop: Boolean? = null) {
                    val expectedInset = if (visibility == View.VISIBLE) toolbarArea.height() else 0
                    fun matchingFrame(): Long? {
                        var frame: Long? = null
                        scenario.onActivity {
                            val page = it.findViewById<ViewGroup>(R.id.web_container).getChildAt(0) as WebView
                            val bar = it.findViewById<View>(R.id.toolbar_container)
                            assertFalse("The address bar resized the page surface", resized)
                            if (bar.visibility == visibility && bar.translationY == 0f &&
                                page.toolbarInset == expectedInset && (atTop == null || page.isScrolledToTop == atTop)
                            ) {
                                frame = page.framesReceived
                            }
                        }
                        return frame
                    }
                    // Let the fling and any viewport resize settle before the next gesture.
                    assertTrue("Expected toolbar visibility=$visibility, atTop=$atTop", waitUntil(PAINT_TIMEOUT_SECONDS) {
                        val frame = matchingFrame() ?: return@waitUntil false
                        Thread.sleep(500)
                        matchingFrame() == frame
                    })
                }

                val page = onView(withId(R.id.web_container))
                // The same swipe must leave the viewport inset intact when the bar is pinned.
                page.perform(swipeUp())
                expectToolbar(View.VISIBLE, atTop = false)
                page.perform(swipeDown())
                expectToolbar(View.VISIBLE)

                store.keepAddressBarVisible = false
                page.perform(swipeUp())
                expectToolbar(View.INVISIBLE, atTop = false)
                assertTrue("The page did not fill the space under the address bar", pageColorCovers(toolbarArea))
                page.perform(swipeDown())
                expectToolbar(View.VISIBLE)
                page.perform(swipeUp())
                expectToolbar(View.INVISIBLE, atTop = false)

                // The site adds a purchase bar while scrolled, then returns to the top with the bar still pinned.
                page.perform(click())
                expectToolbar(View.VISIBLE, atTop = false)
                val footerArea = Rect(toolbarArea).apply { offset(0, -height()) }
                assertFalse("The address bar covered the purchase bar", pageColorCovers(footerArea, minimumPercent = 50))
                page.perform(click())
                expectToolbar(View.VISIBLE, atTop = true)
                page.perform(swipeUp())
                expectToolbar(View.VISIBLE, atTop = false)

                // Remove the purchase bar. Shrinking the page while the toolbar is hidden must bring it back.
                page.perform(click())
                expectToolbar(View.VISIBLE, atTop = true)
                page.perform(swipeUp())
                expectToolbar(View.INVISIBLE, atTop = false)
                page.perform(click())
                expectToolbar(View.VISIBLE, atTop = true)
                page.perform(swipeUp())
                expectToolbar(View.VISIBLE, atTop = true)
            }
        }
    }

    @Test
    fun statusBarFollowsOnlyPinnedHeaders() {
        PageServer().use { server ->
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "headers"))
                .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
            ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                dismissDefaultBrowserPrompt()

                fun expectBar(color: Int) {
                    assertTrue("Expected status bar fill 0x${color.toUInt().toString(16)}", waitUntil(PAINT_TIMEOUT_SECONDS) {
                        var matches = false
                        scenario.onActivity { activity ->
                            val bar = activity.findViewById<View>(R.id.status_bar_background)
                            val page = activity.findViewById<View>(R.id.web_container)
                            val insets = bar.rootWindowInsets ?: return@onActivity
                            val top = insets.getInsets(android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout()).top
                            matches = (bar.background as? ColorDrawable)?.color == color &&
                                bar.height == top && bar.top == page.top && bar.width == page.width
                        }
                        matches
                    })
                }

                // A fixed div with a child covering it. The next header starts further down the document.
                expectBar(Color.rgb(0x17, 0x39, 0x69))
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.TRANSPARENT)
                // Scroll the sticky header to the top, then change its color without changing icon contrast.
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x18, 0x63, 0x36))
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x54, 0x25, 0x41))
                // Scroll it away from the top again, leaving a regular header and a floating button.
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.TRANSPARENT)

                // Check the pixels too, allowing for the system icons and camera cutout.
                fun expectUnderClock(fill: Int) {
                    expectBar(fill)
                    val expected = if (fill == Color.TRANSPARENT) Color.rgb(PAGE_RED, PAGE_GREEN, PAGE_BLUE) else fill
                    val strip = Rect()
                    scenario.onActivity { it.findViewById<View>(R.id.status_bar_background).getGlobalVisibleRect(strip) }
                    if (strip.isEmpty) return
                    strip.top += strip.height() / 2
                    assertTrue("Expected 0x${expected.toUInt().toString(16)} under the clock", waitUntil(PAINT_TIMEOUT_SECONDS) {
                        colorCovers(strip, expected, minimumPercent = 60)
                    })
                }

                // Hide a sticky menu with a negative top inset and slide it back on screen.
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x54, 0x25, 0x41))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)
                // A fixed menu translated above the viewport must disappear too.
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x17, 0x39, 0x69))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)

                // A reading progress track can pin above a poll. Once the poll leaves, use the
                // track's background even when its moving fill covers the center of the screen.
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x42, 0x26, 0x78))
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x24, 0x48, 0x56))
                onView(withId(R.id.web_container)).perform(click())
                expectBar(Color.rgb(0x42, 0x26, 0x78))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)

                // Two rows in a collapsed fixed wrapper, then just the bottom row of a tall sticky header.
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.rgb(0x17, 0x39, 0x69))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.rgb(0x54, 0x25, 0x41))
                // A floating button covers the middle of the toolbar, then remains on its own.
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.rgb(0x18, 0x63, 0x36))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)

                // Only the buttons take input. The two rows paint inside a transparent screen-sized shell.
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.rgb(0x17, 0x39, 0x69))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.rgb(0x54, 0x25, 0x41))
                // Slide the rows away while leaving the shell in place.
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)
                // A sticky row can also pass input through to the page.
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.rgb(0x18, 0x63, 0x36))
                onView(withId(R.id.web_container)).perform(click())
                expectUnderClock(Color.TRANSPARENT)
            }
        }
    }

    /**
     * In dark mode, the engine darkens a light page that has no dark theme of its own. What shows of the page above the
     * viewport, under the clock, is darkened as well, and the status bar's icons turn light over it.
     */
    @Test
    fun aDarkenedPageStaysDarkUnderTheClock() {
        val store = BrowserStore(instrumentation.targetContext)
        val theme = store.theme
        try {
            store.theme = WebViewImplementation.COLOR_SCHEME_DARK
            PageServer().use { server ->
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(server.url + "light"))
                    .setClass(instrumentation.targetContext, LadybirdActivity::class.java)
                ActivityScenario.launch<LadybirdActivity>(intent).use { scenario ->
                    dismissDefaultBrowserPrompt()
                    val darkCanvas = Color.rgb(DARK_CANVAS_RED, DARK_CANVAS_GREEN, DARK_CANVAS_BLUE)
                    // The page has no background of its own, so its white canvas shows below its header.
                    val canvas = visiblePageArea(scenario).apply { top = centerY() }
                    assertTrue("The page was not darkened", waitUntil(LOAD_TIMEOUT_SECONDS) { colorCovers(canvas, darkCanvas) })

                    // Scroll the header far above the viewport, leaving only the canvas under the clock. Sample the
                    // lower part of the strip, allowing for the system icons and camera cutout.
                    onView(withId(R.id.web_container)).perform(click())
                    val strip = Rect()
                    scenario.onActivity { it.findViewById<View>(R.id.status_bar_background).getGlobalVisibleRect(strip) }
                    if (strip.isEmpty)
                        return
                    strip.top += strip.height() / 2
                    assertTrue("The canvas under the clock was not darkened", waitUntil(PAINT_TIMEOUT_SECONDS) {
                        colorCovers(strip, darkCanvas, minimumPercent = 60)
                    })
                    assertTrue("The status bar's icons were dark over a dark page", waitUntil(PAINT_TIMEOUT_SECONDS) {
                        var lightIcons = false
                        scenario.onActivity {
                            lightIcons = !WindowCompat.getInsetsController(it.window, it.window.decorView).isAppearanceLightStatusBars
                        }
                        lightIcons
                    })
                }
            }
        } finally {
            store.theme = theme
        }
    }

    private fun visiblePageArea(scenario: ActivityScenario<LadybirdActivity>): Rect {
        val area = Rect()
        scenario.onActivity {
            it.findViewById<View>(R.id.web_container).getGlobalVisibleRect(area)
            val bar = it.findViewById<View>(R.id.toolbar_container)
            val bounds = Rect()
            if (bar.isShown && bar.getGlobalVisibleRect(bounds))
                area.bottom = bounds.top
        }
        return area
    }

    // The bottom of the surface is behind the toolbar. Start the gesture on the page even in landscape.
    private fun swipeUp() = GeneralSwipeAction(Swipe.FAST, GeneralLocation.CENTER, GeneralLocation.TOP_CENTER, Press.FINGER)

    /**
     * Every start of the app asks to be the default browser, until it is, in a dialog that covers the page. The first
     * start after an update from a version before the rename tells of it instead. The buttons are found by their
     * strings, which are in the app's language.
     */
    private fun dismissDefaultBrowserPrompt() {
        for (button in listOf(R.string.not_now, android.R.string.ok)) {
            try {
                onView(withText(button)).inRoot(isDialog()).perform(click())
                return
            } catch (_: NoMatchingRootException) {
            } catch (_: NoMatchingViewException) {
            }
        }
    }

    /** Whether at least [minimumPercent] of a grid of points have the page's background color. */
    private fun pageColorCovers(area: Rect, minimumPercent: Int = 90) =
        colorCovers(area, Color.rgb(PAGE_RED, PAGE_GREEN, PAGE_BLUE), minimumPercent)

    /** Whether at least [minimumPercent] of a grid of points in [area] have [color]. */
    private fun colorCovers(area: Rect, color: Int, minimumPercent: Int = 90): Boolean {
        val screenshot = instrumentation.uiAutomation.takeScreenshot() ?: return false
        try {
            var matching = 0
            var total = 0
            for (i in 1..9) for (j in 1..9) {
                val x = area.left + area.width() * i / 10
                val y = area.top + area.height() * j / 10
                if (x !in 0 until screenshot.width || y !in 0 until screenshot.height)
                    continue
                total++
                val pixel = screenshot.getPixel(x, y)
                if (abs(Color.red(pixel) - Color.red(color)) < 16 && abs(Color.green(pixel) - Color.green(color)) < 16 &&
                    abs(Color.blue(pixel) - Color.blue(color)) < 16)
                    matching++
            }
            return total > 0 && matching * 100 >= total * minimumPercent
        } finally {
            screenshot.recycle()
        }
    }

    private fun waitUntil(timeoutSeconds: Long, condition: () -> Boolean): Boolean {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(timeoutSeconds)
        while (System.nanoTime() < deadline) {
            if (condition())
                return true
            Thread.sleep(250)
        }
        return condition()
    }

    /**
     * Serves a page that fills itself with one color and, once loaded, asks for /ran with the result of a sum that its
     * script works out, which shows that the page's JavaScript ran.
     */
    private class PageServer : Closeable {
        private val socket = ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"))
        val url = "http://127.0.0.1:${socket.localPort}/"
        val scriptRan = CountDownLatch(1)
        val advanced = CountDownLatch(1)
        val hidden = CountDownLatch(1)
        val visible = CountDownLatch(1)
        @Volatile
        var unexpectedConsent = false
        @Volatile
        var reportedSum: Int? = null

        private val page = """
            <!DOCTYPE html>
            <html><head><title>Smoke test</title><meta name="viewport" content="width=device-width">
            <style>html, body { margin: 0; height: 100%; background: rgb($PAGE_RED, $PAGE_GREEN, $PAGE_BLUE); }</style>
            <script>
                addEventListener("load", () => {
                    let sum = 0;
                    for (let i = 1; i <= 100; i++) sum += i;
                    fetch("/ran?sum=" + sum);
                });
            </script></head><body></body></html>
        """.trimIndent().toByteArray()

        private val article = """
            <!doctype html>
            <article>Visible result: p &lt; 0.01</article><p hidden>Hidden text</p>
            <script>
                document.body.append(document.createComment("x".repeat(17 * 1024 * 1024)));
                addEventListener("load", () => fetch("/ran?sum=0"));
            </script>
        """.trimIndent().toByteArray()

        private val cookies = """
            <!doctype html>
            <meta name="viewport" content="width=device-width">
            <button id="preferences">Cookie settings</button>
            <script>
                addEventListener("load", () => {
                    const banner = document.createElement("div");
                    banner.id = "onetrust-banner-sdk";
                    banner.innerHTML = "<button>Accept all</button>";
                    banner.onclick = () => fetch("/unexpected-consent");
                    document.body.append(banner);
                    if (!document.getElementById("preferences").offsetWidth)
                        fetch("/unexpected-consent");
                    fetch(banner.offsetWidth ? "/visible" : "/hidden");
                });
            </script>
        """.trimIndent().toByteArray()

        private val carousel = """
            <!doctype html>
            <meta name="viewport" content="width=device-width">
            <style>
                body { margin: 0; height: 300vh; background: rgb($PAGE_RED, $PAGE_GREEN, $PAGE_BLUE); }
                section { overflow-x: auto; overflow-y: hidden; }
                div { width: 300vw; height: 100vh; }
            </style>
            <section><div></div></section>
            <script>
                const gallery = document.querySelector("section");
                const track = gallery.firstElementChild;
                let clicked = false;
                gallery.onclick = () => clicked = true;
                if (location.pathname === "/carousel") {
                    gallery.onscroll = () => {
                        if (gallery.scrollLeft > 20) {
                            gallery.onscroll = null;
                            fetch("/advanced");
                        }
                    };
                } else if ("ontouchstart" in window) {
                    const claim = location.pathname === "/claimed";
                    if (!claim) {
                        gallery.style.overflowX = "hidden";
                        gallery.style.touchAction = "pan-y";
                    }
                    let start, moved = false, pointerMoved = false;
                    gallery.onpointermove = e => pointerMoved = e.pointerType === "touch" && e.buttons === 1;
                    gallery.ontouchstart = e => start = e.touches[0];
                    gallery.addEventListener("touchmove", e => {
                        const distance = start.clientX - e.touches[0].clientX;
                        if (Math.abs(distance) <= Math.abs(start.clientY - e.touches[0].clientY)) return;
                        if (claim) e.preventDefault();
                        moved = distance > 20;
                        track.style.transform = "translateX(" + -distance + "px)";
                    }, { passive: !claim });
                    gallery.ontouchend = () => requestAnimationFrame(() => {
                        if (moved && pointerMoved && !clicked && !gallery.scrollLeft)
                            fetch("/advanced");
                    });
                }
            </script>
        """.trimIndent().toByteArray()

        private val pulse = """
            <!doctype html>
            <meta name="viewport" content="width=device-width">
            <style>
                body { height: 500vh; background: rgb($PAGE_RED, $PAGE_GREEN, $PAGE_BLUE); }
                header { position: fixed; top: 0; left: 0; width: 100%; }
                header::after { content: ''; display: inline-block; width: 20px; height: 20px;
                    background: red; animation: pulse 1.6s infinite, blink 1s infinite; }
                @keyframes pulse { from { transform: scale(1.05) } 5% { transform: scale(1.25) }
                    39% { transform: scale(.9) } to { transform: scale(1) } }
                @keyframes blink { from, to { opacity: 1 } 50% { opacity: 0 } }
            </style>
            <header>Live</header>
            <p style="margin-top: 40vh">Scroll past this line</p>
        """.trimIndent().toByteArray()

        private val toolbar = """
            <!doctype html>
            <meta name="viewport" content="width=device-width">
            <style>
                body { margin: 0; height: 2000vh; background: rgb($PAGE_RED, $PAGE_GREEN, $PAGE_BLUE); }
                footer { position: fixed; inset: auto 0 0; padding: 12px; background: white; }
                button { width: 100%; height: 44px; }
            </style>
            <footer hidden><button>Add to cart</button></footer>
            <script>
                const footer = document.querySelector("footer");
                let step = 0;
                addEventListener("click", () => {
                    switch (++step) {
                        case 1: footer.hidden = false; break;
                        case 2: scrollTo(0, 0); break;
                        case 3: footer.remove(); scrollTo(0, 0); break;
                        case 4: document.body.style.height = "100vh"; break;
                    }
                });
            </script>
        """.trimIndent().toByteArray()

        private val headers = """
            <!doctype html>
            <meta name="viewport" content="width=device-width">
            <meta name="theme-color" content="#801020">
            <style>
                body { margin: 0; height: 300vh; background: white; }
                header { height: 120px; background: orange; }
                #fixed { position: fixed; inset: 0 0 auto; height: 48px; background: #173969; z-index: 1; }
                #fixed div { height: 100%; }
                #sticky { position: sticky; top: 0; height: 48px; background: #186336; }
                #sticky.sliding { top: -40px; height: 40px; contain: strict; transition: transform .2s; }
                #track { position: sticky; top: 0; height: 4px; background: #244856; contain: strict; z-index: 2; }
                #track div { height: 100%; background: #108060; transform: translateX(-75%); }
                article { background: rgb($PAGE_RED, $PAGE_GREEN, $PAGE_BLUE); height: 300vh; }
                button { position: fixed; top: 0; left: 45%; width: 10%; height: 24px; }
            </style>
            <header></header>
            <button></button>
            <div id="track" hidden><div></div></div>
            <nav id="sticky"></nav>
            <div id="fixed"><div></div></div>
            <article></article>
            <script>
                const menu = document.getElementById("sticky");
                const track = document.getElementById("track");
                let step = 0;
                addEventListener("click", () => {
                    switch (++step) {
                        case 1: document.getElementById("fixed").remove(); break;
                        case 2: scrollTo(0, 200); break;
                        case 3: menu.style.background = "#542541"; break;
                        case 4: scrollTo(0, 0); break;
                        case 5:
                            document.querySelector("button").remove();
                            menu.className = "sliding";
                            scrollTo(0, 400);
                            break;
                        case 6: menu.style.transform = "translateY(40px)"; break;
                        case 7: menu.style.transform = "none"; break;
                        case 8:
                            menu.className = "";
                            menu.style.cssText = "position:fixed; inset:0 0 auto; background:#173969";
                            break;
                        case 9: menu.style.transform = "translateY(-100%)"; break;
                        case 10:
                            track.hidden = false;
                            menu.style.cssText = "position:fixed; inset:4px 0 auto; height:56px; background:#422678";
                            break;
                        case 11:
                            menu.hidden = true;
                            track.firstElementChild.style.transform = "translateX(-25%)";
                            scrollTo(0, 800);
                            break;
                        case 12: menu.hidden = false; break;
                        case 13:
                            menu.remove();
                            track.remove();
                            break;
                        case 14:
                            menu.style.cssText = "position:fixed; inset:0 0 auto; height:0; background:transparent";
                            menu.innerHTML = '<div style="position:absolute; inset:0 0 auto; height:56px; background:#173969"></div>' +
                                '<div style="position:absolute; inset:56px 0 auto; height:40px; background:#422678"></div>';
                            document.querySelector("article").before(menu);
                            break;
                        case 15:
                            menu.replaceChildren();
                            menu.style.cssText = "top:-144px; height:200px; background:#542541";
                            break;
                        case 16:
                            menu.style.cssText = "margin:0 16px";
                            document.body.appendChild(document.createElement("button"));
                            break;
                        case 17:
                            menu.remove();
                            document.querySelector("button").remove();
                            break;
                        case 18:
                            menu.style.cssText = "position:fixed; inset:0; height:auto; background:transparent; pointer-events:none";
                            menu.innerHTML = '<div><div style="height:56px; background:#173969">' +
                                '<button style="position:static; pointer-events:auto"></button></div>' +
                                '<div style="height:40px; background:#422678"></div></div>';
                            document.querySelector("article").before(menu);
                            break;
                        case 19:
                            if (document.elementFromPoint(innerWidth / 2, 1) !== document.querySelector("article"))
                                break;
                            menu.firstElementChild.firstElementChild.style.background = "#542541";
                            scrollTo(0, 500);
                            break;
                        case 20:
                            menu.firstElementChild.style.transform = "translateY(-100%)";
                            break;
                        case 21:
                            menu.replaceChildren();
                            menu.style.cssText = "pointer-events:none";
                            break;
                        case 22: menu.style.visibility = "hidden"; break;
                    }
                });
            </script>
        """.trimIndent().toByteArray()

        // A light page without a background of its own, nor a dark theme. Below its header, its canvas shows.
        private val light = """
            <!doctype html>
            <meta name="viewport" content="width=device-width">
            <style>
                body { margin: 0; height: 400vh; }
                header { height: 30vh; background: rgb($PAGE_RED, $PAGE_GREEN, $PAGE_BLUE); }
            </style>
            <header></header>
            <script>
                addEventListener("click", () => scrollTo(0, innerHeight));
            </script>
        """.trimIndent().toByteArray()

        init {
            thread(isDaemon = true, name = "SmokeTest page server") {
                while (!socket.isClosed) {
                    val client = try { socket.accept() } catch (_: Exception) { break }
                    thread(isDaemon = true) { client.use(::answer) }
                }
            }
        }

        private fun answer(client: Socket) {
            val requestLine = client.getInputStream().bufferedReader().readLine() ?: return
            val path = requestLine.split(' ').getOrNull(1) ?: return
            val (status, type, body) = when {
                path == "/" -> Triple("200 OK", "text/html; charset=utf-8", page)
                path == "/article" -> Triple("200 OK", "text/html; charset=utf-8", article)
                path == "/cookies" -> Triple("200 OK", "text/html; charset=utf-8", cookies)
                path == "/hidden" || path == "/visible" || path == "/unexpected-consent" -> {
                    when (path) {
                        "/hidden" -> hidden.countDown()
                        "/visible" -> visible.countDown()
                        else -> unexpectedConsent = true
                    }
                    Triple("204 No Content", "text/plain", ByteArray(0))
                }
                path == "/carousel" || path == "/gallery" || path == "/claimed" -> Triple("200 OK", "text/html; charset=utf-8", carousel)
                path == "/advanced" -> {
                    advanced.countDown()
                    Triple("204 No Content", "text/plain", ByteArray(0))
                }
                path == "/pulse" -> Triple("200 OK", "text/html; charset=utf-8", pulse)
                path == "/toolbar" -> Triple("200 OK", "text/html; charset=utf-8", toolbar)
                path == "/headers" -> Triple("200 OK", "text/html; charset=utf-8", headers)
                path == "/light" -> Triple("200 OK", "text/html; charset=utf-8", light)
                path.startsWith("/ran?sum=") -> {
                    reportedSum = path.substringAfter("=").toIntOrNull()
                    scriptRan.countDown()
                    Triple("204 No Content", "text/plain", ByteArray(0))
                }
                else -> Triple("404 Not Found", "text/plain", ByteArray(0))
            }
            val head = "HTTP/1.1 $status\r\nContent-Type: $type\r\nContent-Length: ${body.size}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
            client.getOutputStream().run {
                write(head.toByteArray())
                write(body)
                flush()
            }
        }

        override fun close() = socket.close()
    }

    private companion object {
        const val LOAD_TIMEOUT_SECONDS = 60L
        const val PAINT_TIMEOUT_SECONDS = 20L
        const val EXPECTED_SUM = 5050
        const val PAGE_RED = 0x12
        const val PAGE_GREEN = 0xA8
        const val PAGE_BLUE = 0x6B
        // The dark Canvas system color, which force-dark turns a white canvas into.
        const val DARK_CANVAS_RED = 0x1C
        const val DARK_CANVAS_GREEN = 0x1C
        const val DARK_CANVAS_BLUE = 0x1E
    }
}
