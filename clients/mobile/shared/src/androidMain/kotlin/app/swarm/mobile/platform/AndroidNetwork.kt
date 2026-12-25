package app.swarm.mobile.platform

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkCapabilities.TRANSPORT_CELLULAR
import android.net.NetworkCapabilities.TRANSPORT_ETHERNET
import android.net.NetworkCapabilities.TRANSPORT_WIFI
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

private val OFFLINE = NetworkState(online = false, mobileData = false, id = null)

/**
 * The network Android uses by default. One without internet still counts as
 * online: servers at home don't need it.
 */
class AndroidNetwork(context: Context) : NetworkMonitor {
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)
    private val current = MutableStateFlow(
        connectivity.activeNetwork?.let { describe(it, connectivity.getNetworkCapabilities(it)) } ?: OFFLINE,
    )
    override val state: StateFlow<NetworkState> = current.asStateFlow()

    init {
        connectivity.registerDefaultNetworkCallback(
            object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                    current.value = describe(network, capabilities)
                }

                override fun onLost(network: Network) {
                    current.value = OFFLINE
                }
            },
        )
    }

    private fun describe(network: Network, capabilities: NetworkCapabilities?) = NetworkState(
        online = true,
        mobileData = capabilities != null && capabilities.hasTransport(TRANSPORT_CELLULAR) &&
            !capabilities.hasTransport(TRANSPORT_WIFI) && !capabilities.hasTransport(TRANSPORT_ETHERNET),
        id = network.networkHandle.toString(),
    )
}
