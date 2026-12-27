package app.swarm.tv.app

import android.app.Application
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import app.swarm.tv.app.data.AndroidCatalogCache
import app.swarm.tv.app.data.AndroidClientNotificationStore
import app.swarm.tv.app.data.AndroidConnectionStore
import app.swarm.tv.app.data.AndroidDisconnectedServerStore
import app.swarm.tv.app.data.AndroidKidModeStore
import app.swarm.tv.app.data.AndroidLanConnectionStore
import app.swarm.tv.app.data.AndroidLikedEntriesStore
import app.swarm.tv.app.data.AndroidWatchStateStore
import app.swarm.tv.app.data.AndroidWatchlistStore
import app.swarm.tv.app.data.LanDiscoveryManager
import app.swarm.tv.app.data.SwarmViewModel
import app.swarm.tv.app.data.UiState
import app.swarm.tv.core.catalog.CatalogGrouping
import app.swarm.tv.core.catalog.MergedEntry
import app.swarm.tv.core.peer.CatalogEntry
import app.swarm.tv.core.peer.MediaKind
import app.swarm.tv.core.peer.PlaybackMode
import app.swarm.tv.core.rest.DeviceType
import app.swarm.tv.core.rest.SwarmDevice
import app.swarm.tv.core.token.InMemoryTokenStore
import java.security.KeyPairGenerator
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers

/**
 * Issue #784: "Handle catalog updates and the episode grouping after a save off
 * the main thread." A server that was out of reach answers while something is
 * playing. Only its status changes, yet the open library is rebuilt around it.
 * Driven through the same private step the change feed uses.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], application = Application::class)
class StatusChangeRegroupTest {
    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val fingerprint = "cd".repeat(32)
    private val device = SwarmDevice("server", "Den", DeviceType.SERVER, fingerprint, online = false)

    /** A library that counts how often it is walked through on the main thread. */
    private class Library(private val items: List<MergedEntry>) : AbstractList<MergedEntry>() {
        var walkedOnMain = 0
        override val size get() = items.size
        override fun get(index: Int) = items[index]
        override fun iterator(): Iterator<MergedEntry> {
            if (Looper.myLooper() == Looper.getMainLooper()) walkedOnMain++
            return items.iterator()
        }
    }

    private fun entry(entry: CatalogEntry) = MergedEntry(entry.entryKey, listOf("server"), entry)

    private fun idle() = repeat(20) {
        shadowOf(Looper.getMainLooper()).idle()
        Thread.sleep(10)
    }

    private fun viewModel(): SwarmViewModel {
        val certificate = CertificateFactory.getInstance("X.509").generateCertificate(
            """
            -----BEGIN CERTIFICATE-----
            MIIBGjCBwgIJAMA7AJCfOZyTMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCnN3YXJt
            LXRlc3QwIBcNMjYxMjI0MTYxMjEyWhgPMjEyNjExMzAxNjEyMTJaMBUxEzARBgNV
            BAMMCnN3YXJtLXRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASVZnL9nJgP
            tdogoeESalEQ4u6QbDwqj96jcxzPcq8KuzoZW3lkv27Gv9wU6L+8yuh0+e+etbtT
            3tJAFkHJCBWLMAoGCCqGSM49BAMCA0cAMEQCIHygbAqwNidHWUFLpVg8kAudBL5W
            0vTCQKnyqyM1S+eYAiBov3i+CmXtH4UXxwLCnlF2oxRfYsQZiqImTzrcLO9lYA==
            -----END CERTIFICATE-----
            """.trimIndent().byteInputStream(),
        ) as X509Certificate
        return SwarmViewModel(
            InMemoryTokenStore(), "machine", "ab".repeat(32), certificate,
            KeyPairGenerator.getInstance("EC").generateKeyPair().private,
            AndroidWatchStateStore(application), AndroidWatchlistStore(application), AndroidConnectionStore(application),
            AndroidLikedEntriesStore(application), AndroidKidModeStore(application),
            AndroidClientNotificationStore(application), LanDiscoveryManager(application),
            AndroidLanConnectionStore(application), AndroidDisconnectedServerStore(application),
            AndroidCatalogCache(application), "", { "" },
        )
    }

    @Test
    fun `a server answering during playback does not regroup the library on the main thread`() {
        val viewModel = viewModel()
        idle()
        @Suppress("UNCHECKED_CAST")
        val state = ReflectionHelpers.getField<Any>(viewModel, "_state") as MutableStateFlow<UiState>
        @Suppress("UNCHECKED_CAST")
        val unreachable = ReflectionHelpers.getField<Any>(viewModel, "_unreachableServerFingerprints")
            as MutableStateFlow<Set<String>>

        val episode = entry(CatalogEntry("e", "e", MediaKind.EPISODE, "e", size = 1, showTitle = "S", season = 1, episode = 1))
        val track = entry(CatalogEntry("t", "t", MediaKind.TRACK, "t", size = 1, artist = "A", album = "B", trackNumber = 1))
        fun catalog(library: Library) =
            UiState.Catalog(listOf(device), entries = library, loading = false, unreachable = listOf(device))

        val walks = listOf<Triple<String, MergedEntry, (UiState.Catalog) -> UiState>>(
            Triple("an episode playing from its show's seasons", episode) { catalog ->
                val shows = CatalogGrouping.browsableShows(listOf(episode))
                UiState.ShowSeasons(catalog, catalog, shows, shows.first())
            },
            Triple("a song playing from its artist's albums", track) { catalog ->
                val artists = CatalogGrouping.groupTracksByArtistAlbum(listOf(track))
                UiState.ArtistAlbums(catalog, catalog, artists, artists.first())
            },
        ).map { (label, playing, origin) ->
            val library = Library(listOf(playing))
            state.value = UiState.Player(
                "url", "title", PlaybackMode.DIRECT, playing.fingerprint, 0.0, 0.0, 1L, null, playing, null,
                origin(catalog(library)), "server", "session",
            )
            unreachable.value = setOf(fingerprint)
            library.walkedOnMain = 0

            ReflectionHelpers.callInstanceMethod<Unit>(
                viewModel, "noteAnswered", ReflectionHelpers.ClassParameter.from(SwarmDevice::class.java, device),
            )
            idle()

            "$label: ${library.walkedOnMain}"
        }

        assertEquals(
            listOf("an episode playing from its show's seasons: 0", "a song playing from its artist's albums: 0"),
            walks,
        )
    }
}
