/**
 * Keeps the item D-pad focus is on where it is on screen while live data
 * changes the list or grid around it (#781). By default a lazy list only
 * follows its first visible item, so anything added between that one and the
 * focused one would push focus out of view.
 */
package app.swarm.tv.app.ui.screens

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged

/** Which item of one list or grid holds focus, by the item's key. */
internal class FocusedItem {
    var key: Any? = null
        private set

    /** Goes on the item listed under [itemKey], or on anything inside it that holds its focusable parts. */
    fun track(itemKey: Any): Modifier = Modifier.onFocusChanged {
        if (it.hasFocus) key = itemKey else if (key == itemKey) key = null
    }
}

/** [keys] are all the items of the list, in order. Takes effect before the list is measured with them. */
@Composable
internal fun rememberFocusedItem(state: LazyListState, keys: List<Any>): FocusedItem {
    val focused = remember(state) { FocusedItem() }
    DisposableEffect(keys) {
        focused.key?.let { state.holdInPlace(it, keys) }
        onDispose {}
    }
    return focused
}

@Composable
internal fun rememberFocusedItem(state: LazyGridState, keys: List<Any>): FocusedItem {
    val focused = remember(state) { FocusedItem() }
    DisposableEffect(keys) {
        state.layoutInfo.visibleItemsInfo.firstOrNull { it.key == focused.key }?.let { item ->
            val index = keys.indexOf(item.key)
            if (index >= 0) state.requestScrollToItem(index, -item.offset.y)
        }
        onDispose {}
    }
    return focused
}

/** Leaves the item with [key] at its present offset once the list holds [keys]. */
internal fun LazyListState.holdInPlace(key: Any, keys: List<Any>) {
    val item = layoutInfo.visibleItemsInfo.firstOrNull { it.key == key } ?: return
    val index = keys.indexOf(key)
    if (index >= 0) requestScrollToItem(index, -item.offset)
}

/** [LazyListScope.item], tracked by [focused]. */
internal fun LazyListScope.trackedItem(
    focused: FocusedItem,
    key: Any,
    contentType: Any? = null,
    content: @Composable () -> Unit,
) = item(key = key, contentType = contentType) { Box(focused.track(key)) { content() } }

/** [itemsIndexed], tracked by [focused]. */
internal fun <T> LazyListScope.trackedItems(
    focused: FocusedItem,
    items: List<T>,
    key: (T) -> Any,
    contentType: (T) -> Any?,
    content: @Composable (Int, T) -> Unit,
) = itemsIndexed(items, { _, item -> key(item) }, { _, item -> contentType(item) }) { index, item ->
    Box(focused.track(key(item))) { content(index, item) }
}
