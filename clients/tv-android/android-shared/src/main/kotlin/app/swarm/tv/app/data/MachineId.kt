package app.swarm.tv.app.data

import android.content.Context
import java.util.UUID

/**
 * Pseudonymous installation identifier. Existing paired sessions keep their
 * saved credentials and are still authenticated by the original certificate.
 */
@Synchronized
fun androidMachineId(context: Context): String {
    val state = context.getSharedPreferences("swarm_installation", Context.MODE_PRIVATE)
    val existing = state.getString("id", null)
    if (existing != null) return existing
    return UUID.randomUUID().toString().also { id -> check(state.edit().putString("id", id).commit()) }
}
