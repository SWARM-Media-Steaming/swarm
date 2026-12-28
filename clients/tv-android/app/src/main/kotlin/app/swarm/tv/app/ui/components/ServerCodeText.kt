package app.swarm.tv.app.ui.components

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.swarm.tv.app.data.CODE_APPROVED
import app.swarm.tv.app.data.CODE_ON_ITS_WAY
import app.swarm.tv.app.data.CODE_UNAVAILABLE
import app.swarm.tv.app.data.CODE_WAITING
import app.swarm.tv.app.data.ServerCode
import app.swarm.tv.app.ui.UatTestTags
import app.swarm.tv.app.ui.theme.SwarmAccent
import app.swarm.tv.app.ui.theme.SwarmMuted
import app.swarm.tv.app.ui.theme.SwarmText
import app.swarm.tv.core.catalog.FIRST_LIBRARY_LOAD

/** The code to enter in SWARM Server and what to do with it. Keeps its height, so nothing around it moves as the code changes. */
@Composable
fun ServerCodeText(code: ServerCode, firstLibraryLoad: Boolean, modifier: Modifier = Modifier) {
    Column(modifier.height(132.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        val digits = code.code
        if (digits == null) {
            Spacer(Modifier.height(44.dp))
            Text(
                when {
                    code.approved && firstLibraryLoad -> FIRST_LIBRARY_LOAD
                    code.approved -> CODE_APPROVED
                    code.unavailable -> CODE_UNAVAILABLE
                    else -> CODE_ON_ITS_WAY
                },
                color = SwarmText,
                fontSize = 18.sp,
                textAlign = TextAlign.Center,
            )
        } else {
            Text(code.instructions, color = SwarmText, fontSize = 15.sp, textAlign = TextAlign.Center)
            Spacer(Modifier.height(10.dp))
            Text(
                digits.chunked(4).joinToString("  "),
                Modifier.testTag(UatTestTags.ACTIVATION_CODE),
                color = SwarmAccent,
                fontSize = 48.sp,
                fontWeight = FontWeight.Black,
            )
            Spacer(Modifier.height(10.dp))
            Text(CODE_WAITING, color = SwarmMuted, fontSize = 13.sp, textAlign = TextAlign.Center)
        }
    }
}
