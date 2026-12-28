package app.swarm.tv.app.ui.screens

import androidx.activity.compose.BackHandler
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.swarm.tv.app.ui.components.OnlyButton
import app.swarm.tv.app.ui.components.SwarmLoadingIndicator
import app.swarm.tv.app.ui.theme.SwarmError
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
