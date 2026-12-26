@file:Suppress("PackageDirectoryMismatch")
package androidx.compose.ui.viewinterop
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import platform.UIKit.UIView
@Composable fun UIKitView(factory: () -> UIView, modifier: Modifier) = Box(modifier)
