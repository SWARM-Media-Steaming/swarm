package app.swarm.mobile.android

import app.swarm.mobile.AppModel
import app.swarm.mobile.fakes.FakePlatform
import app.swarm.mobile.fakes.MOBILE_DATA
import app.swarm.mobile.fakes.STUDIO
import app.swarm.mobile.fakes.movie
import app.swarm.mobile.platform.PlaybackSource
import app.swarm.mobile.platform.Platform
import app.swarm.mobile.platform.ServerTransport
import app.swarm.tv.core.capability.CapabilityProfile
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.rest.SwarmDevice
import kotlin.test.assertEquals
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class VideoLimitsTest {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)

    @After
    fun stop() = scope.cancel()

    /** The app in the foreground on [fake], whose servers answer a request to play through [answer]. */
    private fun appWith(
        fake: FakePlatform,
        entry: CatalogEntry,
        answer: suspend (ask: suspend () -> PlaybackSource) -> PlaybackSource,
    ): Pair<AppModel, MergedEntry> {
        val transport = object : ServerTransport by fake.servers {
            override suspend fun preparePlayback(
                server: SwarmDevice,
                entryKey: String,
                startSecs: Long,
                capabilities: CapabilityProfile,
            ) = answer { fake.servers.preparePlayback(server, entryKey, startSecs, capabilities) }
        }
        val platform = object : Platform by fake {
            override val servers: ServerTransport = transport
        }
        fake.servers.libraries[STUDIO.certFingerprint] = listOf(entry)
        fake.nearby.value = listOf(STUDIO)
        val model = AppModel(platform, scope, Dispatchers.Unconfined)
        model.saved.homeServers.value = listOf(STUDIO)
        model.enterForeground()
        return model to model.library.view.value.entries.single()
    }

    /**
     * Issue #709: "Video stops and saves its position when the app goes to the background." A
     * converted stream of a file whose length the server couldn't read has no known runtime
     * (state-model.md, "Up next when credits start"). Fire TV saves the position there too.
     */
    @Test
    fun `leaving the app keeps the place in a video whose length is not known`() {
        for (durationSecs in listOf(5_400.0, null)) {
            val fake = FakePlatform()
            val (model, bees) = appWith(fake, movie("Bees").copy(durationSecs = durationSecs)) { ask ->
                ask().copy(mode = PlaybackMode.HLS)
            }
            model.play(bees)
            fake.video.reach(600_000)
            model.enterBackground()
            model.enterForeground()
            model.play(bees)
            assertEquals(600, fake.servers.startedAtSecs.last(), "length $durationSecs")
        }
    }

    /**
     * Issue #709: "On mobile data, limit streams to 720p and 4 Mbps by default." The request can
     * outlive the network it was made on: a dead connection is replaced and asked the same again
     * (CatalogSession.preparePlayback).
     */
    @Test
    fun `leaving Wi-Fi while a video is getting ready still plays the smaller size`() {
        val fake = FakePlatform()
        val ready = CompletableDeferred<Unit>()
        val (model, bees) = appWith(fake, movie("Bees")) { ask ->
            ready.await()
            ask()
        }
        model.play(bees)
        fake.networkState.value = MOBILE_DATA
        ready.complete(Unit)

        assertEquals("session-${fake.servers.asked.size}", model.video.state.value?.session?.id)
        val playing = fake.servers.asked.last()
        assertEquals(Triple(1280, 720, 4_000_000L), Triple(playing.maxWidth, playing.maxHeight, playing.maxBitrate))
    }
}
