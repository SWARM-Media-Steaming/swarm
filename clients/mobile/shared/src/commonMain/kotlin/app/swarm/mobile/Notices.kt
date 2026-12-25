/** Short messages shown over whatever screen is up. */
package app.swarm.mobile

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

enum class NoticeKind(val showMs: Long) { SUCCESS(4_000), WARNING(5_000), ERROR(7_000) }

data class Notice(val id: Long, val message: String, val kind: NoticeKind)

private const val MAX_NOTICES = 4

class Notices {
    private var lastId = 0L
    private val current = MutableStateFlow<List<Notice>>(emptyList())
    val shown: StateFlow<List<Notice>> = current.asStateFlow()

    /** Saying the same thing again restarts its timer instead of stacking a copy. */
    fun show(message: String, kind: NoticeKind) {
        val notice = Notice(++lastId, message, kind)
        current.update { (it.filterNot { other -> other.message == message } + notice).takeLast(MAX_NOTICES) }
    }

    fun dismiss(id: Long) = current.update { it.filterNot { notice -> notice.id == id } }
}
