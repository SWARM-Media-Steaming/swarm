package app.swarm.mobile

import app.swarm.mobile.platform.PlayerEvent
import app.swarm.mobile.platform.PlayerItem
import app.swarm.tv.core.connect.ConnectionEvidence
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.classifyConnectionFailure
import app.swarm.tv.core.peer.SubtitleTrack
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import platform.UIKit.UIView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TestTimeSource

class IosTest {
    @Test
    fun connectionFailuresExplainEachLibraryOutcome() {
        val cases = mapOf(
            "offline" to ConnectionFailure.DEVICE_OFFLINE,
            "service_unreachable" to ConnectionFailure.SERVICE_DOWN,
            "server_offline" to ConnectionFailure.SERVER_OFF,
            "no_answer" to ConnectionFailure.NO_ANSWER,
            "udp_blocked" to ConnectionFailure.NETWORK_BLOCKED,
            "network_blocked" to ConnectionFailure.NETWORK_BLOCKED,
            "not_authorized" to ConnectionFailure.NOT_APPROVED,
            "identity_mismatch" to ConnectionFailure.NOT_APPROVED,
            "cancelled" to ConnectionFailure.NO_ANSWER,
            "internal" to ConnectionFailure.NO_ANSWER,
        )
        cases.forEach { (code, expected) ->
            assertEquals(expected, failureOf(code), code)
            // What the screen shows comes from the attempt, with the phone's monitor still saying online.
            val evidence = ConnectionEvidence(online = true, serviceReachable = true, serverOnline = true, attempt = attemptFor(code))
            assertEquals(expected, classifyConnectionFailure(evidence), code)
            assertTrue(messageFor(code, "Home").isNotBlank(), code)
        }
    }

    @Test
    fun negotiationOffersHlsForAFileAvPlayerCannotOpen() {
        val profile = iosCapabilities()
        assertFalse("mkv" in profile.containers)
        assertTrue("hls" in profile.containers)
        assertTrue("mp4" in profile.containers && "aac" in profile.audioCodecs)
        assertFalse("dts" in profile.audioCodecs)
    }

    @Test
    fun aStreamTheServerStoppedSendingIsNotCalledUnplayable() {
        mapOf(5 to false, 45 to true).forEach { (waitedSecs, lost) ->
            val time = TestTimeSource()
            val engine = IosEngine(RecordingPlayer(), time)
            val events = IosEvents(engine)
            val heard = mutableListOf<PlayerEvent>()
            val listening = CoroutineScope(Dispatchers.Unconfined).launch { engine.events.collect(heard::add) }
            engine.load(PlayerItem("one", "http://127.0.0.1:1/a/home/movie", false, 1000, "Film"), 0, true)
            events.progress("one", 0, -1, playing = true, buffering = true)
            time += waitedSecs.seconds
            events.progress("one", 0, -1, playing = true, buffering = true)
            events.failed("one")
            listening.cancel()
            assertEquals(lost, (heard.single() as? PlayerEvent.ServerLost)?.gaveUp ?: false, "$waitedSecs s")
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun returningToForegroundWaitsForTheLatestProxyAndKeepsBothPositions() = runTest {
        // UIKit and the native replies run on the main queue. Let each request
        // start before sending the next event, even when Main.immediate queues it.
        Dispatchers.setMain(StandardTestDispatcher(testScheduler))
        val native = FakeNative()
        val video = RecordingPlayer()
        val music = RecordingPlayer()
        val app = IosApp(native, video, music, "iPhone", "a".repeat(64), "1", null)
        try {
            val item = PlayerItem("one", "http://127.0.0.1:1/old/home/movie", false, 1000, "Film",
                artworkUrl = "http://127.0.0.1:1/old/home/art",
                subtitles = listOf(SubtitleTrack("1", "en", "English", "external", "http://127.0.0.1:1/old/home/captions")))
            video.engine.load(item, 15_000, true)
            music.engine.load(item.copy(sessionId = "two"), 500, false)
            music.engine.queueNext(item.copy(sessionId = "three"))
            app.foreground()
            runCurrent()
            assertEquals(1, native.replies.size)
            app.networkChanged(online = true, mobile = false)
            runCurrent()
            assertEquals(2, native.replies.size)
            native.replies.first().finish("""{"result":{"proxy":"ok"}}""", "")
            runCurrent()
            assertTrue(video.media == null && music.media == null)
            native.replies.last().finish("""{"result":{"proxy":"moved"}}""", "")
            runCurrent()
            assertEquals(15_000L, video.position)
            assertEquals(500L, music.position)
            assertTrue(video.playing)
            assertFalse(music.playing)
            assertEquals("http://127.0.0.1:2/new/home/movie", video.media?.url)
            assertEquals("http://127.0.0.1:2/new/home/art", music.media?.artwork)
            assertEquals("http://127.0.0.1:2/new/home/captions", video.media?.subtitles?.single()?.url)
            assertEquals(video.media?.url, music.queued?.url)
        } finally {
            app.close()
            Dispatchers.resetMain()
        }
    }
}

private class FakeNative : IosNative {
    val replies = mutableListOf<IosReply>()
    override fun request(operation: String, argument: String, json: String, reply: IosReply): IosCancellation {
        replies += reply
        return object : IosCancellation { override fun cancel() = Unit }
    }
    override fun rest(method: String, path: String, token: String?, body: String?, reply: IosReply) = error("no service")
    override fun proxy(server: String, path: String) = "http://127.0.0.1:2/new/$server$path"
    override fun disconnect(server: String) = Unit
    override fun read(key: String): String? = null
    override fun write(key: String, value: String?) = Unit
    override fun token(): String? = null
    override fun saveToken(value: String?) = true
    override fun browse(discovery: IosDiscovery?) = Unit
    override fun licenses() = Unit
}

private class RecordingPlayer : IosPlayer {
    var position = 0L
    var playing = false
    var media: IosMedia? = null
    var queued: IosMedia? = null
    lateinit var engine: IosEngine
    override fun attach(events: IosEvents) { engine = events.engine }
    override fun load(media: IosMedia, position: Long, play: Boolean) {
        this.media = media
        this.position = position
        playing = play
    }
    override fun queue(media: IosMedia?) { queued = media }
    override fun play() { playing = true }
    override fun pause() { playing = false }
    override fun seek(position: Long) { this.position = position }
    override fun repeatOne(enabled: Boolean) = Unit
    override fun audio(id: String) = Unit
    override fun subtitles(id: String?) = Unit
    override fun stop(comingBack: Boolean) { media = null; queued = null }
    override fun picture(): UIView = error("no view")
    override fun fullscreen(enabled: Boolean, landscape: Boolean) = Unit
}
