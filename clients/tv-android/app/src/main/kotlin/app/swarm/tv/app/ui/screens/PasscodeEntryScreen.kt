/** TV activation screens used from the main SWARM dashboard. */
package app.swarm.tv.app.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.swarm.tv.R
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.components.OnlyButton
import app.swarm.tv.app.ui.components.SwarmLoadingIndicator
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmError
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmText

@Composable
fun DemoConnectionScreen(error: String?, onBack: () -> Unit) {
    BackHandler(onBack = onBack)
    Column(
        modifier = Modifier.fillMaxSize().padding(48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        if (error == null) {
            Text("Connecting to SWARM Demo", color = SwarmText, fontSize = 26.sp, fontWeight = FontWeight.Black)
            Spacer(Modifier.height(18.dp))
            SwarmLoadingIndicator()
        } else {
            Text(error, color = SwarmError, fontSize = 18.sp)
        }
        Spacer(Modifier.height(24.dp))
        OnlyButton(onBack) { Text(if (error == null) "Cancel" else "Back") }
    }
}

@Composable
fun ActivationRequestScreen(onCancel: () -> Unit) {
    BackHandler(onBack = onCancel)
    Column(
        modifier = Modifier.fillMaxSize().padding(48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Image(painter = painterResource(R.drawable.mascot), contentDescription = null, modifier = Modifier.height(72.dp))
        Spacer(Modifier.height(18.dp))
        Text("Creating a secure code", color = SwarmText, fontSize = 26.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(18.dp))
        SwarmLoadingIndicator()
        Spacer(Modifier.height(18.dp))
        Text("This should only take a moment.", color = SwarmMuted, fontSize = 15.sp)
        Spacer(Modifier.height(24.dp))
        OnlyButton(onCancel, Modifier.testTag(UatTestTags.ACTIVATION_CANCEL_BUTTON)) { Text("Cancel") }
    }
}

@Composable
fun ActivationCodeScreen(
    code: String,
    errorMessage: String?,
    onCancel: () -> Unit,
) {
    BackHandler(onBack = onCancel)
    Column(
        modifier = Modifier.fillMaxSize().padding(48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Image(painter = painterResource(R.drawable.mascot), contentDescription = null, modifier = Modifier.height(72.dp))
        Spacer(Modifier.height(18.dp))
        Text("Approve this TV", color = SwarmText, fontSize = 26.sp, fontWeight = FontWeight.Black)
        Spacer(Modifier.height(10.dp))
        Text("Enter this temporary code under My Devices in the media server app", color = SwarmMuted, fontSize = 15.sp)
        Spacer(Modifier.height(26.dp))
        Text(
            code.chunked(4).joinToString("  "),
            modifier = Modifier.testTag(UatTestTags.ACTIVATION_CODE),
            color = SwarmAccent,
            fontSize = 46.sp,
            fontWeight = FontWeight.Black,
        )
        Spacer(Modifier.height(14.dp))
        if (errorMessage == null) {
            // The SWARM service keeps a code for ten minutes.
            Text("Waiting for approval · expires in about ten minutes", color = SwarmMuted, fontSize = 13.sp)
        } else {
            Text(errorMessage, color = SwarmError, fontSize = 14.sp)
        }
        Spacer(Modifier.height(24.dp))
        OnlyButton(onCancel, Modifier.testTag(UatTestTags.ACTIVATION_CANCEL_BUTTON)) { Text("Cancel") }
    }
}
