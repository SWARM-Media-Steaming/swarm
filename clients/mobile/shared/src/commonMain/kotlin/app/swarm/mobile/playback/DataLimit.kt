/** Keeps video small on mobile data unless its owner asks for the original. */
package app.swarm.mobile.playback

import app.swarm.tv.core.capability.CapabilityProfile

private const val MOBILE_WIDTH = 1280
private const val MOBILE_HEIGHT = 720
private const val MOBILE_BITRATE = 4_000_000L

/**
 * What to tell a server this device can play right now. Applied last, to
 * capabilities already worked out, because working them out only ever raises
 * them. The server then sends a copy within these limits.
 */
fun capabilitiesFor(device: CapabilityProfile, mobileData: Boolean, originalOnMobileData: Boolean): CapabilityProfile =
    if (!mobileData || originalOnMobileData) {
        device
    } else {
        device.copy(
            maxWidth = minOf(device.maxWidth, MOBILE_WIDTH),
            maxHeight = minOf(device.maxHeight, MOBILE_HEIGHT),
            maxBitrate = minOf(device.maxBitrate, MOBILE_BITRATE),
        )
    }
