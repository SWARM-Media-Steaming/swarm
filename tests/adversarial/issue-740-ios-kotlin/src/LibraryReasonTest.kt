package app.swarm.mobile

import app.swarm.mobile.platform.DeviceFacts
import app.swarm.tv.app.data.LanServer
import app.swarm.mobile.platform.NetworkState
import app.swarm.tv.core.connect.ConnectionFailure
import app.swarm.tv.core.connect.ConnectionFailure.*
import app.swarm.tv.core.connect.connectionFailureMessage
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import platform.UIKit.UIView
import platform.posix.usleep
import kotlin.test.Test
import kotlin.test.assertEquals

/** The whole app model on the real iOS transport, with only the library's answers scripted. */
@OptIn(ExperimentalCoroutinesApi::class)
class LibraryReasonTest {
    private class Library(val code: String) : IosNative {
        val settings = mutableMapOf<String, String>()
        override fun request(operation: String, argument: String, json: String, reply: IosReply): IosCancellation {
            if (operation == "connect") reply.finish("""{"error":{"code":"$code","message":"scripted"}}""", "")
            return object : IosCancellation { override fun cancel() = Unit }
        }
        override fun rest(method: String, path: String, token: String?, body: String?, reply: IosReply) = error("no service")
        override fun proxy(server: String, path: String): String? = null
        override fun disconnect(server: String) = Unit
        override fun read(key: String) = settings[key]
        override fun write(key: String, value: String?) { if (value == null) settings -= key else settings[key] = value }
        override fun token(): String? = null
        override fun saveToken(value: String?) = true
        override fun browse(discovery: IosDiscovery?) = Unit
        override fun licenses() = Unit
    }

    private object Silent : IosPlayer {
        override fun attach(events: IosEvents) = Unit
        override fun load(media: IosMedia, position: Long, play: Boolean) = Unit
        override fun queue(media: IosMedia?) = Unit
        override fun play() = Unit
        override fun pause() = Unit
        override fun seek(position: Long) = Unit
        override fun repeatOne(enabled: Boolean) = Unit
        override fun audio(id: String) = Unit
        override fun subtitles(id: String?) = Unit
        override fun stop(comingBack: Boolean) = Unit
        override fun picture(): UIView = error("no view")
        override fun fullscreen(enabled: Boolean, landscape: Boolean) = Unit
    }

    /** "Map every library error code to the shared connection failure messages, so the user is told why a connection failed". */
    @Test
    fun theLibrarysReasonIsTheOneTheUserReads() = runTest {
        val wrong = mutableListOf<String>()
        mapOf(
            "server_offline" to SERVER_OFF,
            "network_blocked" to NETWORK_BLOCKED,
            "not_authorized" to NOT_APPROVED,
            "offline" to DEVICE_OFFLINE,
        ).forEach { (code, reason: ConnectionFailure) ->
            val main = StandardTestDispatcher(testScheduler)
            val platform = IosPlatform(Library(code), DeviceFacts("iPhone", "device", "a".repeat(64), "ios", "1", iosCapabilities()),
                null, IosEngine(Silent), IosEngine(Silent), backgroundScope)
            // The phone's own monitor has not noticed anything, so only the library knows the reason.
            platform.path.value = NetworkState(online = true, mobileData = false, id = "1")
            val model = AppModel(platform, backgroundScope, main)
            model.saved.homeServers.value = listOf(LanServer("home", "Studio", "192.0.2.10", 8543, 8544, "b".repeat(64)))
            model.refresh()
            var shown: String? = null
            // Loading hops through a real background thread, so give it real time. Block rather than
            // suspend: runTest would otherwise advance the clock and fire the app's timeouts.
            for (attempt in 1..500) {
                runCurrent()
                shown = model.servers.rows.value.singleOrNull()?.problem
                if (shown != null) break
                usleep(10_000u)
            }
            val expected = connectionFailureMessage(reason, "Studio")
            if (shown != expected) wrong += "$code: expected <$expected> but the user reads <$shown>"
        }
        assertEquals(emptyList(), wrong)
    }
}
