package app.swarm.tv.app

import android.app.Application
import android.content.Context
import android.graphics.Bitmap
import android.media.AudioManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performSemanticsAction
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.BrowsePreview
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.screens.BrowsePreviewPlayer
import app.swarm.tv.app.ui.screens.PlaybackPlayerConfig
import app.swarm.tv.app.ui.screens.PlayerScreen
import app.swarm.tv.app.ui.screens.VideoPlayerPool
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.peer.SkipSegment
import app.swarm.tv.core.peer.SkipSegmentKind
import java.io.Closeable
import java.io.File
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.time.Duration
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/** Issue #691: SWARM's players take and give up audio focus, so they are never
 * heard over another app and never silence each other. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class PlayerAudioFocusTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val audio = shadowOf(context.getSystemService(Context.AUDIO_SERVICE) as AudioManager)
    private val pool = VideoPlayerPool(context)
    private val players = mutableListOf<ExoPlayer>()
    private val servers = CopyOnWriteArrayList<Closeable>()

    @Test
    fun `a player that hangs is noticed, and a working one is not`() {
        val main = shadowOf(Looper.getMainLooper())
        fun letTimePass() = repeat(16) { main.idleFor(Duration.ofSeconds(1)); Thread.sleep(20) }
        val player = video()
        letTimePass()
        assertFalse(FrozenPlayers.frozen.value)

        val hang = CountDownLatch(1)
        Handler(player.playbackLooper).post { hang.await() }
        // Releasing the player afterwards would wait for it, so let go either way.
        val noticed = try {
            letTimePass()
            FrozenPlayers.frozen.value
        } finally {
            hang.countDown()
        }
        assertTrue(noticed)

        letTimePass()
        assertFalse(FrozenPlayers.frozen.value)
    }

    @After
    fun releasePlayers() {
        players.forEach { it.release() }
        servers.forEach { it.close() }
    }

    private fun video(session: String = "movie"): ExoPlayer =
        pool.activate(
            PlaybackPlayerConfig(
                sessionId = session,
                url = soundFile(),
                title = session,
                maxBitrate = 1_000_000L,
                subtitles = emptyList(),
                resumePositionSecs = 0.0,
            ),
        ).also { players += it; idle() }

    private fun song(url: String = soundFile(), onEnded: () -> Unit = {}): ExoPlayer =
        buildMusicPlayer(context, onEnded).also {
            players += it
            it.setMediaItem(MediaItem.fromUri(url))
            it.playWhenReady = true
            it.prepare()
            idle()
        }

    private fun idle() = shadowOf(Looper.getMainLooper()).idle()

    /** Also moves Robolectric's clock on, which a player that is loading waits for. */
    private fun waitFor(done: () -> Boolean) =
        compose.waitUntil(10_000) { shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(10)); done() }

    /** Moves a screen on by [ms]. The players only notice a failed load once
     * their own clock moves too, by [playersMs]. */
    private fun step(ms: Long, playersMs: Long = 0) {
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(playersMs))
        compose.mainClock.advanceTimeBy(ms)
        idle()
    }

    private fun stepUntil(what: String, playersMs: Long = 0, done: () -> Boolean) {
        val giveUpAt = System.nanoTime() + 20_000_000_000L
        while (!done()) {
            assertTrue(what, System.nanoTime() < giveUpAt)
            Thread.sleep(5)
            step(50, playersMs)
        }
    }

    private fun shows(tag: String) =
        compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    /** The focus request a player made last; its listener is how the system reaches that player. */
    private fun lastRequest() = audio.lastAudioFocusRequest

    private fun send(change: Int, request: org.robolectric.shadows.ShadowAudioManager.AudioFocusRequest = lastRequest()) {
        val listener = request.listener
            ?: ReflectionHelpers.callInstanceMethod<AudioManager.OnAudioFocusChangeListener>(
                request.audioFocusRequest, "getOnAudioFocusChangeListener",
            )
        listener.onAudioFocusChange(change)
        idle()
    }

    private fun abandoned() = audio.lastAbandonedAudioFocusRequest

    /** Silence; a real audio track for Media3 to select. */
    private fun sound(seconds: Double): ByteArray {
        val data = (seconds * 16_000).toInt()
        return ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
            .put("RIFF".toByteArray()).putInt(36 + data).put("WAVEfmt ".toByteArray())
            .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(data).array()
    }

    private fun soundFile(seconds: Double = 0.1): String =
        Uri.fromFile(File(context.cacheDir, "tone-$seconds.wav").apply { writeBytes(sound(seconds)) }).toString()

    /** Never ends: Robolectric's audio output swallows loaded sound at once,
     * so a file of any length may be over before a busy machine gets to it. */
    private fun endlessSound(): String = stallingUrl(sound(60.0), sendUpTo = 44 + 50 * 16_000)

    @Test
    fun `tracks that load during a brief loss do not take the sound back`() {
        val mayLoad = CountDownLatch(1)
        val player = song(serve { from, out -> mayLoad.await(); out.sendFile(sound(60.0), from) })
        val request = lastRequest()

        send(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, request)
        mayLoad.countDown()
        waitFor { player.playbackState == Player.STATE_READY }

        assertTrue("asked for focus again", lastRequest() === request)
        assertFalse(player.isPlaying)
        send(AudioManager.AUDIOFOCUS_GAIN, request)
        assertTrue(player.isPlaying)
    }

    @Test
    fun `up next waits while another app has the sound`() {
        data class Case(
            val label: String,
            val url: String,
            val resumeSecs: Double,
            /** Reaches SWARM once Up next is showing; null if it never got the sound at all. */
            val change: Int?,
            val promptStays: Boolean,
            /** The countdown has run out and the next episode is still on its way. */
            val queued: Boolean = false,
        )
        var case by mutableStateOf<Case?>(null)
        var advanced = false
        var held = false
        val wholeEpisode = soundFile(seconds = 60.0)
        val unfinished = endlessSound()
        compose.mainClock.autoAdvance = false
        compose.setContent {
            case?.let { current ->
                // The ended case has no credits marker, so only reaching the end offers Up next.
                val creditsAtMs = if (current.url == unfinished) 40_000L else null
                key(current.label) {
                    Episode(current.label, current.url, current.resumeSecs, creditsAtMs, onHold = { held = true }) {
                        advanced = true
                    }
                }
            }
        }

        listOf(
            Case("credits, permanent", unfinished, 45.0, AudioManager.AUDIOFOCUS_LOSS, promptStays = false),
            Case("ended, permanent", wholeEpisode, 60.0, AudioManager.AUDIOFOCUS_LOSS, promptStays = true),
            Case("credits, brief", unfinished, 45.0, AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, promptStays = true),
            Case("queued, permanent", wholeEpisode, 60.0, AudioManager.AUDIOFOCUS_LOSS, promptStays = true, queued = true),
            Case("queued, brief", wholeEpisode, 60.0, AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, promptStays = true, queued = true),
            // Nothing to play: Media3 ends such a stream even while paused.
            Case("ended, refused", soundFile(seconds = 0.0), 0.0, change = null, promptStays = true),
        ).forEach {
            if (it.change == null) audio.setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)
            case = null
            step(500) // The previous case's screen is gone before this one opens.
            advanced = false
            case = it
            stepUntil("${it.label}: no Up next") { shows(UatTestTags.CONTINUE_OVERLAY) }
            if (it.queued) {
                stepUntil("${it.label}: countdown never ran out") { advanced }
                advanced = false
            }
            val request = lastRequest()
            held = false

            it.change?.let { change -> send(change, request) }
            repeat(120) { step(100) }

            assertFalse("${it.label}: advanced", advanced)
            if (it.change != null) assertTrue("${it.label}: anything on its way is held", held)
            assertTrue("${it.label}: took the sound back", lastRequest() === request)
            assertEquals(it.label, it.promptStays, shows(UatTestTags.CONTINUE_OVERLAY))
            assertEquals(it.label, !it.promptStays, shows(UatTestTags.PAUSE_RESUME_BUTTON))

            if (it.change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
                send(AudioManager.AUDIOFOCUS_GAIN, request)
                repeat(120) { step(100) }
                assertTrue("${it.label}: countdown carries on", advanced)
            }
        }
    }

    @Test
    fun `an expired stream reopens only when SWARM may be heard`() {
        val lost = AudioManager.AUDIOFOCUS_LOSS
        val brief = AudioManager.AUDIOFOCUS_LOSS_TRANSIENT
        var episode by mutableStateOf<Pair<String, String>?>(null)
        var reopened = 0
        compose.mainClock.autoAdvance = false
        compose.setContent {
            episode?.let { (label, url) ->
                key(label) { Episode(label, url, resumeSecs = 0.0, creditsAtMs = null, onExpired = { reopened++ }) {} }
            }
        }

        listOf(
            Triple("video, playing", false, null),
            Triple("video, lost for good", false, lost),
            Triple("video, brief loss", false, brief),
            Triple("song, playing", true, null),
            Triple("song, lost for good", true, lost),
            Triple("song, brief loss", true, brief),
        ).forEach { (label, isSong, change) ->
            reopened = 0
            val serverIsBack = CountDownLatch(1)
            val refused = AtomicInteger()
            // Keeps the stream waiting, as during an outage, then no longer knows it.
            val url = serve { _, out ->
                serverIsBack.await()
                out.write("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".toByteArray())
                out.flush()
                refused.incrementAndGet()
            }
            val previous = audio.lastAudioFocusRequest
            var play = {
                compose.onNodeWithTag(UatTestTags.PAUSE_RESUME_BUTTON, useUnmergedTree = true)
                    .performSemanticsAction(SemanticsActions.OnClick)
                Unit
            }
            if (isSong) {
                val player = song(url)
                player.addListener(object : Player.Listener {
                    override fun onPlayerError(error: PlaybackException) {
                        player.reopenIfExpired(error) { reopened++ }
                    }
                })
                play = player::play
            } else {
                episode = label to url
            }
            stepUntil("$label: never asked for the sound") { audio.lastAudioFocusRequest !== previous }
            val request = lastRequest()

            change?.let { send(it, request) }
            serverIsBack.countDown()
            stepUntil("$label: stream still known", playersMs = 10) { refused.get() > 0 }
            if (change != null) {
                repeat(50) { Thread.sleep(2); step(100, playersMs = 10) }
                assertEquals("$label: reopened by itself", 0, reopened)
                assertTrue("$label: took the sound back", lastRequest() === request)
                if (change == brief) send(AudioManager.AUDIOFOCUS_GAIN, request) else play()
            }

            stepUntil("$label: never reopened", playersMs = 10) { reopened > 0 }
            assertEquals(label, 1, reopened)
            episode = null
            step(500)
        }
    }

    @Test
    fun `a song that ends moves on to the next one only when SWARM may be heard`() {
        // Nothing to play: Media3 ends such a stream even while paused.
        val song = sound(seconds = 0.0)
        listOf(
            "playing" to null,
            "lost for good" to AudioManager.AUDIOFOCUS_LOSS,
            "brief loss" to AudioManager.AUDIOFOCUS_LOSS_TRANSIENT,
        ).forEach { (label, change) ->
            var movedOn = 0
            val serverGoesOn = CountDownLatch(1)
            val url = serve { from, out ->
                serverGoesOn.await()
                out.sendFile(song, from)
            }
            val player = song(url) { movedOn++ }
            val request = lastRequest()

            change?.let { send(it, request) }
            serverGoesOn.countDown()
            waitFor { player.playbackState == Player.STATE_ENDED }
            idle()
            if (change != null) {
                assertEquals("$label: moved on by itself", 0, movedOn)
                if (change == AudioManager.AUDIOFOCUS_LOSS) player.play() else send(AudioManager.AUDIOFOCUS_GAIN, request)
                idle()
            }

            assertEquals(label, 1, movedOn)
        }
    }

    /** Serves [file] but never anything from [sendUpTo] on. */
    private fun stallingUrl(file: ByteArray, sendUpTo: Int): String =
        serve { from, out -> out.sendFile(file, from, sendUpTo) }

    private fun OutputStream.sendFile(file: ByteArray, from: Int, sendUpTo: Int = file.size) {
        write(
            ("HTTP/1.1 206 Partial Content\r\nContent-Type: audio/wav\r\n" +
                "Content-Range: bytes $from-${file.size - 1}/${file.size}\r\n" +
                "Content-Length: ${file.size - from}\r\n\r\n").toByteArray(),
        )
        if (from < sendUpTo) write(file, from, sendUpTo - from)
        flush()
    }

    /** A media server; [respond] gets the first byte asked for. */
    private fun serve(respond: (from: Int, out: OutputStream) -> Unit): String {
        val server = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1")).also { servers += it }
        thread(isDaemon = true) {
            while (true) {
                val socket = runCatching { server.accept() }.getOrNull() ?: break
                servers += socket
                thread(isDaemon = true) {
                    runCatching {
                        val request = socket.getInputStream().bufferedReader()
                        var from = 0
                        generateSequence { request.readLine()?.takeIf(String::isNotEmpty) }.forEach { line ->
                            Regex("(?i)range: bytes=(\\d+)-.*").matchEntire(line)
                                ?.let { from = it.groupValues[1].toInt() }
                        }
                        respond(from, socket.getOutputStream())
                    }
                }
            }
        }
        return "http://127.0.0.1:${server.localPort}/episode.wav"
    }

    @androidx.compose.runtime.Composable
    private fun Episode(
        id: String,
        url: String,
        resumeSecs: Double,
        creditsAtMs: Long?,
        onExpired: () -> Unit = {},
        onHold: () -> Unit = {},
        onContinue: () -> Unit,
    ) {
        PlayerScreen(
            sessionId = id,
            url = url,
            title = id,
            playbackMode = PlaybackMode.DIRECT,
            resumePositionSecs = resumeSecs,
            positionOffsetSecs = 0.0,
            mediaDurationSecs = 60.0,
            maxBitrate = 1_000_000L,
            subtitles = emptyList(),
            entry = MergedEntry(
                fingerprint = id,
                sources = listOf("server"),
                entry = CatalogEntry(
                    entryKey = id,
                    fingerprint = id,
                    kind = MediaKind.EPISODE,
                    title = id,
                    size = 1,
                    durationSecs = 60.0,
                    skipSegments = listOfNotNull(creditsAtMs?.let { SkipSegment(SkipSegmentKind.CREDITS, startMs = it) }),
                ),
            ),
            recommendations = emptyList(),
            artworkUrl = { null },
            hasNext = true,
            nextTitle = "next",
            nextArtworkUrl = null,
            preloadedNext = null,
            onBack = {},
            onPositionUpdate = { _, _ -> },
            onContinue = onContinue,
            onPlayRecommendation = {},
            onPreloadNext = {},
            onSeekOutsideBuffer = { _, _ -> },
            onPlaybackSessionExpired = { _, _ -> onExpired() },
            onServerOffline = {},
            onPlaybackRuntimeError = { _, _ -> },
            onPlaybackBuffering = {},
            onPlaybackQualityReduced = {},
            onReportProblem = { _, _ -> },
            onHoldPendingPlayback = onHold,
        )
    }

    @Test
    fun `starting a video or a song requests focus for that kind of content`() {
        listOf(
            Triple("video", C.AUDIO_CONTENT_TYPE_MOVIE, { video() }),
            Triple("song", C.AUDIO_CONTENT_TYPE_MUSIC, { song() }),
        ).forEach { (label, contentType, start) ->
            val player = start()

            val request = lastRequest().audioFocusRequest
            assertEquals(label, AudioManager.AUDIOFOCUS_GAIN, request.focusGain)
            assertEquals(label, contentType, request.audioAttributes.contentType)
            assertEquals(label, C.USAGE_MEDIA, request.audioAttributes.usage)
            assertTrue(label, player.playWhenReady)
        }
    }

    @Test
    fun `permanent loss pauses for good and brief loss carries on`() {
        listOf("video" to { video() }, "song" to { song() }).forEach { (label, start) ->
            val player = start()
            val request = lastRequest()

            send(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, request)
            assertEquals(label, Player.PLAYBACK_SUPPRESSION_REASON_TRANSIENT_AUDIO_FOCUS_LOSS, player.playbackSuppressionReason)
            send(AudioManager.AUDIOFOCUS_GAIN, request)
            assertEquals(label, Player.PLAYBACK_SUPPRESSION_REASON_NONE, player.playbackSuppressionReason)
            assertTrue(label, player.playWhenReady)

            send(AudioManager.AUDIOFOCUS_LOSS, request)
            assertFalse(label, player.playWhenReady)
            send(AudioManager.AUDIOFOCUS_GAIN, request)
            assertFalse(label, player.playWhenReady)
        }
    }

    @Test
    fun `refused focus leaves the player paused`() {
        audio.setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)

        listOf("video" to { video() }, "song" to { song() }).forEach { (label, start) ->
            assertFalse(label, start().playWhenReady)
        }
    }

    @Test
    fun `pause stop and close release focus and play asks again`() {
        listOf<Pair<String, (ExoPlayer) -> Unit>>(
            "pause" to { it.pause() },
            "stop" to { it.stop() },
            "close" to { it.release() },
        ).forEach { (label, end) ->
            val player = song()
            val request = lastRequest().audioFocusRequest

            end(player)
            idle()

            assertEquals(label, request, abandoned())
        }

        val paused = video()
        paused.pause()
        idle()
        audio.setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)
        paused.play()
        idle()
        assertFalse("play after pause asks again", paused.playWhenReady)
    }

    @Test
    fun `the next episode or song plays when the old player loses focus to it`() {
        listOf<Triple<String, () -> ExoPlayer, () -> ExoPlayer>>(
            Triple("episode", { video("one") }, { video("two") }),
            Triple("preloaded episode", { video("three") }, {
                pool.preload(PlaybackPlayerConfig("four", soundFile(), "four", 1_000_000L, emptyList(), 0.0))
                idle()
                val before = lastRequest()
                video("four").also { assertTrue("promotion requests focus", lastRequest() !== before) }
            }),
            Triple("song", { song() }, { song() }),
        ).forEach { (label, first, second) ->
            first()
            val oldRequest = lastRequest()
            val next = second()

            send(AudioManager.AUDIOFOCUS_LOSS, oldRequest)

            assertTrue(label, next.playWhenReady)
        }
    }

    @Test
    fun `a preview with sound takes focus and full playback takes over from it`() {
        var showPreview by mutableStateOf(true)
        compose.setContent {
            if (showPreview) {
                BrowsePreviewPlayer(
                    preview = BrowsePreview("song", soundFile(), 1_000_000L, 0L, "server", "preview"),
                    shouldPlay = true,
                    onFinished = {},
                    hasVideo = false,
                )
            }
        }
        waitFor { audio.lastAudioFocusRequest != null }
        val previewRequest = lastRequest()
        assertEquals(C.AUDIO_CONTENT_TYPE_MUSIC, previewRequest.audioFocusRequest.audioAttributes.contentType)

        val movie = video()
        send(AudioManager.AUDIOFOCUS_LOSS, previewRequest)
        showPreview = false
        compose.waitForIdle()

        assertTrue(movie.playWhenReady)
    }

    @Test
    fun `a stream with no sound neither takes focus nor makes music on hold give it up`() {
        val picture = File(context.cacheDir, "still.png")
        picture.outputStream().use { Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it) }
        val player = ExoPlayer.Builder(context).buildWithAudioFocus(C.AUDIO_CONTENT_TYPE_MOVIE).also { players += it }
        player.setMediaItem(MediaItem.Builder().setUri(Uri.fromFile(picture)).setImageDurationMs(5_000).build())
        player.prepare()
        waitFor { !player.currentTracks.isEmpty }

        player.play()
        idle()

        assertTrue(player.playWhenReady)
        assertNull(audio.lastAudioFocusRequest)

        player.pause()
        val music = song()
        val request = lastRequest()
        val handoff = MusicPreviewHandoff()
        handoff.update(music, previewActive = true)
        player.play()
        idle()
        assertTrue("asked for focus", lastRequest() === request)
        assertNull("gave up focus", abandoned())

        send(AudioManager.AUDIOFOCUS_LOSS, request)
        handoff.update(music, previewActive = false)
        assertFalse("took the sound back", music.playWhenReady)
    }

    @Test
    fun `the remote's media buttons decide what music on hold does after a preview`() {
        data class Case(
            val label: String,
            val key: Int?,
            /** Otherwise the preview is still loading when the button is pressed. */
            val previewPlays: Boolean,
            val musicPlays: Boolean,
        )
        val sound = endlessSound()
        // A preview that never loads.
        val silence = serve { _, _ -> Thread.sleep(60_000) }
        var preview by mutableStateOf<BrowsePreview?>(null)
        var music by mutableStateOf<ExoPlayer?>(null)
        var handoff by mutableStateOf(MusicPreviewHandoff())
        val keys = MiniPlayerKeys()
        compose.setContent {
            PauseMusicForPreview(music, preview?.sessionId, handoff)
            preview?.let { BrowsePreviewPlayer(it, shouldPlay = true, onFinished = {}, hasVideo = false) }
        }
        fun settle() {
            compose.waitForIdle()
            idle()
            compose.waitForIdle()
        }

        listOf(true, false).flatMap { plays ->
            listOf(
                Case("no button", null, plays, musicPlays = true),
                Case("Pause", KeyEvent.KEYCODE_MEDIA_PAUSE, plays, musicPlays = false),
                Case("Play", KeyEvent.KEYCODE_MEDIA_PLAY, plays, musicPlays = true),
                Case("Play/Pause", KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, plays, musicPlays = true),
            )
        }.forEach { case ->
            val label = "${case.label}, preview ${if (case.previewPlays) "playing" else "loading"}"
            val player = song(sound)
            val request = lastRequest()
            handoff = MusicPreviewHandoff()
            music = player
            settle()
            keys.controls = musicControls(player, 0L, handoff, stopPreview = { preview = null }, next = {}, previousTrack = {})
            preview = BrowsePreview(label, if (case.previewPlays) sound else silence, 1_000_000L, 0L, "server", label)
            settle()
            if (case.previewPlays) waitFor { lastRequest() !== request }
            assertFalse("$label: music under the preview", player.playWhenReady)

            case.key?.let { keys.dispatch(KeyEvent(KeyEvent.ACTION_DOWN, it)) }
            settle()
            if (case.key != null && case.musicPlays) assertNull("$label: preview still up", preview)
            preview = null
            settle()

            assertEquals(label, case.musicPlays, player.playWhenReady)
            music = null
            player.release()
            settle()
        }
    }

    @Test
    fun `minimized music resumes after a preview once no other app has the sound`() {
        val gain = AudioManager.AUDIOFOCUS_GAIN
        val lost = AudioManager.AUDIOFOCUS_LOSS
        val brief = AudioManager.AUDIOFOCUS_LOSS_TRANSIENT
        val leavesApp = 0 // Not a focus change: the viewer leaves SWARM.
        data class Case(
            val label: String,
            /** Reaches the music before the preview opens. */
            val before: Int? = null,
            /** Whether the preview gets to play, and so takes the sound. If not, it is still loading. */
            val previewPlays: Boolean = true,
            /** The preview gives way to another one, which is still loading. */
            val thenNext: Boolean = false,
            /** Happens while a preview is open. */
            val during: Int? = null,
            /** The preview's time runs out while its card stays focused. */
            val timesOut: Boolean = false,
            /** Happens after the preview closed. */
            val after: Int? = null,
            val waits: Boolean = false,
            /** A preview still on its way must be dropped, or it takes the sound back once loaded. */
            val dropsPreview: Boolean = false,
            val resumes: Boolean,
        )
        var preview by mutableStateOf<BrowsePreview?>(null)
        var case by mutableStateOf(Case("", resumes = true))
        var music by mutableStateOf<ExoPlayer?>(null)
        val dropped = mutableListOf<Boolean>()
        var handoff by mutableStateOf(MusicPreviewHandoff())
        compose.setContent {
            PauseMusicForPreview(music, preview?.takeIf { !it.released }?.sessionId, handoff)
            preview?.let { open ->
                BrowsePreviewPlayer(
                    open,
                    shouldPlay = case.previewPlays && open.sessionId == case.label,
                    onFinished = { preview = open.copy(released = true) },
                    // Waiting for a picture that never comes is what times out.
                    hasVideo = case.timesOut,
                )
            }
        }
        fun settle() {
            compose.waitForIdle()
            idle()
            compose.waitForIdle()
        }
        fun happens(event: Int) {
            val request = lastRequest()
            // Android tells an app nothing once it has given up the sound.
            assertFalse("${case.label}: SWARM cannot hear of it", request.audioFocusRequest == abandoned())
            if (event == leavesApp) handoff.cancel() else send(event, request)
            settle()
        }
        val sound = endlessSound()

        listOf(
            Case("left alone", resumes = true),
            Case("lost for good", during = lost, dropsPreview = true, resumes = false),
            Case("brief loss, then free", during = brief, after = gain, waits = true, resumes = true),
            Case("brief loss outlasts the preview", during = brief, timesOut = true, after = gain, waits = true, resumes = true),
            Case("brief loss, then lost for good", during = brief, after = lost, waits = true, resumes = false),
            Case("brief loss, then SWARM is left", during = brief, after = leavesApp, waits = true, resumes = false),
            Case("lost for good while loading", previewPlays = false, during = lost, dropsPreview = true, resumes = false),
            Case("brief loss while loading", previewPlays = false, during = brief, after = gain, waits = true, dropsPreview = true, resumes = true),
            Case("SWARM is left while loading", previewPlays = false, during = leavesApp, resumes = false),
            Case("left alone, next preview loading", thenNext = true, resumes = true),
            Case("lost for good, next preview loading", thenNext = true, during = lost, dropsPreview = true, resumes = false),
            Case("brief loss, next preview loading", thenNext = true, during = brief, after = gain, waits = true, dropsPreview = true, resumes = true),
            Case("brief loss over before closing", before = brief, previewPlays = false, during = gain, resumes = true),
            Case("brief loss before the preview", before = brief, previewPlays = false, after = gain, waits = true, resumes = true),
            Case("brief loss, but the preview played", before = brief, resumes = true),
        ).forEach {
            case = it
            val player = song(sound)
            val musicRequest = lastRequest()
            handoff = MusicPreviewHandoff { forGood -> dropped += forGood }
            music = player
            settle()
            case.before?.let(::happens)

            preview = BrowsePreview(case.label, sound, 1_000_000L, 0L, "server", case.label)
            settle()
            if (case.previewPlays) waitFor { lastRequest() !== musicRequest }
            if (case.thenNext) {
                preview = BrowsePreview("next", sound, 1_000_000L, 0L, "server", "next")
                settle()
            }
            assertFalse("${case.label}: music under the preview", player.isPlaying)
            val request = lastRequest()
            dropped.clear()
            case.during?.let(::happens)
            assertEquals("${case.label}: preview dropped", case.dropsPreview, case.during.let { it == lost } in dropped)
            if (case.timesOut) {
                compose.mainClock.advanceTimeBy(21_000)
                settle()
                assertEquals("${case.label}: preview over", true, preview?.released)
            }
            assertFalse("${case.label}: music before closing", player.isPlaying)
            preview = null
            settle()

            if (case.waits) {
                assertFalse("${case.label}: music over the other app", player.isPlaying)
                assertTrue("${case.label}: took the sound back early", lastRequest() === request)
            }
            case.after?.let(::happens)

            val hasSound = player.playWhenReady &&
                player.playbackSuppressionReason == Player.PLAYBACK_SUPPRESSION_REASON_NONE
            assertEquals(case.label, case.resumes, hasSound)
            assertEquals("${case.label}: gave up the sound", !case.resumes, lastRequest().audioFocusRequest == abandoned())
            music = null
            player.release()
            settle()
        }
    }
}
