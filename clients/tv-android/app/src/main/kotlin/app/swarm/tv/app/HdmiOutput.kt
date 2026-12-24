package app.swarm.tv.app

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import app.swarm.tv.app.data.SwarmViewModel

/** How long HDMI must stay gone before it counts. A format change (surround
 * sound, 4K) can be reported as a remove followed at once by an add. */
internal const val HDMI_REMOVAL_SETTLE_MS = 1_500L

/**
 * Calls [onRemoved] when this device's HDMI output is unplugged, or the TV on
 * the other end switches input or turns off (#692). Home and Power are handled
 * by ON_PAUSE, which a Fire TV Stick or Cube does not get for these.
 *
 * Only a removal counts, so a device that never had an HDMI output (a TV with
 * Fire TV built in) is never affected. ARC/eARC are deliberately not included:
 * those are a TV's link to a soundbar, not a source device's link to its TV.
 *
 * AudioDeviceCallback exists from API 23, below this app's minimum, so the
 * ACTION_HDMI_AUDIO_PLUG broadcast is not needed.
 */
@Composable
internal fun OnHdmiOutputRemoved(enabled: Boolean = true, onRemoved: () -> Unit) {
    val context = LocalContext.current.applicationContext
    val latestOnRemoved = rememberUpdatedState(onRemoved)
    DisposableEffect(context, enabled) {
        val listener = { latestOnRemoved.value() }
        if (enabled) HdmiOutputWatcher.add(context, listener)
        onDispose { if (enabled) HdmiOutputWatcher.remove(listener) }
    }
}

/**
 * Nothing is playing yet while a stream is being negotiated, so there is no
 * player to pause: ask for it to open paused instead. Keyed on the request
 * itself rather than the screen, because the mini player's next song is
 * fetched with the browse screen showing and no player at all.
 */
@Composable
internal fun HoldPendingPlaybackOnHdmiRemoval(viewModel: SwarmViewModel) {
    val pending by viewModel.playbackPending.collectAsState()
    OnHdmiOutputRemoved(enabled = pending, onRemoved = viewModel::holdPendingPlayback)
}

/**
 * One system callback shared by everything that plays. Sharing it means a
 * player created while a removal is still settling is told about it too. Used
 * from the main thread only.
 */
private object HdmiOutputWatcher {
    private val handler = Handler(Looper.getMainLooper())
    private val listeners = mutableListOf<() -> Unit>()
    private var audioManager: AudioManager? = null

    private val settle = Runnable {
        val outputs = audioManager?.getDevices(AudioManager.GET_DEVICES_OUTPUTS) ?: return@Runnable
        if (outputs.none { it.isHdmiOutput() }) listeners.toList().forEach { it() }
    }

    // The list of already-connected devices Android sends on registration
    // arrives as an "added" event, which never pauses anything.
    private val callback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>) {
            if (addedDevices.any { it.isHdmiOutput() }) handler.removeCallbacks(settle)
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>) {
            if (removedDevices.none { it.isHdmiOutput() }) return
            handler.removeCallbacks(settle)
            handler.postDelayed(settle, HDMI_REMOVAL_SETTLE_MS)
        }
    }

    // Deferred so that one screen handing over to the next, which removes
    // the old listener before adding the new one, keeps a pending removal.
    private val unregisterIfUnused = Runnable {
        if (listeners.isNotEmpty()) return@Runnable
        handler.removeCallbacks(settle)
        audioManager?.unregisterAudioDeviceCallback(callback)
        audioManager = null
    }

    fun add(context: Context, listener: () -> Unit) {
        listeners += listener
        handler.removeCallbacks(unregisterIfUnused)
        if (audioManager == null) {
            audioManager = context.getSystemService(AudioManager::class.java)
                ?.also { it.registerAudioDeviceCallback(callback, handler) }
        }
    }

    fun remove(listener: () -> Unit) {
        listeners -= listener
        if (listeners.isEmpty()) handler.post(unregisterIfUnused)
    }

    private fun AudioDeviceInfo.isHdmiOutput() = isSink && type == AudioDeviceInfo.TYPE_HDMI
}
