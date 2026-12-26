@file:Suppress("PackageDirectoryMismatch")
package androidx.compose.ui.window
import androidx.compose.runtime.Composable
import platform.UIKit.UIViewController
class ComposePage(val content: @Composable () -> Unit) : UIViewController()
fun ComposeUIViewController(content: @Composable () -> Unit): UIViewController = ComposePage(content)
