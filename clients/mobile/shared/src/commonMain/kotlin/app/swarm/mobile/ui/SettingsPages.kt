/** Settings: servers, this device, Kid Mode, resolved problems, mobile data, and about the app. */
package app.swarm.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import app.swarm.mobile.AppModel
import app.swarm.mobile.KidRules
import app.swarm.mobile.PIN_LENGTH
import app.swarm.mobile.Page
import app.swarm.mobile.connect.AddRequest
import app.swarm.mobile.connect.ServerRow
import app.swarm.mobile.connect.ServerStanding
import app.swarm.mobile.data.DataSettings
import app.swarm.mobile.data.ResolvedProblem
import app.swarm.tv.app.data.RatingScale
import app.swarm.tv.core.peer.MediaKind

@Composable
fun SettingsPage(model: AppModel) {
    PageColumn {
        Heading("Settings")
        ServersSection(model)
        DeviceSection(model)
        val kidMode by model.kidMode.settings.collectAsState()
        Section("Kid Mode") {
            Text(if (kidMode?.enabled == true) "On. Only what you allow is shown." else "Off. The whole library is shown.", color = Swarm.Muted)
            SwarmButton(if (kidMode?.enabled == true) "Manage Kid Mode" else "Turn on Kid Mode", { model.navigator.open(Page.KidMode) })
        }
        DataSection(model)
        val problems by model.saved.resolvedProblems.flow.collectAsState()
        Section("Notifications") {
            val waiting = problems.count { !it.dismissed }
            Text(if (waiting == 0) "No resolved problems to read." else "$waiting resolved.", color = Swarm.Muted)
            SwarmButton("Resolved problems", { model.navigator.open(Page.Problems) }, quiet = true)
        }
        Section("About") {
            Text("SWARM ${model.platform.device.appVersion}", color = Swarm.Muted)
            model.platform.showLicenses?.let { show ->
                SwarmButton("Third-party licences", show, quiet = true)
            }
            val links = LocalUriHandler.current
            SwarmButton("Privacy policy", { links.openUri(PRIVACY_POLICY) }, quiet = true)
        }
    }
}

@Composable
private fun PageColumn(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()), horizontalAlignment = Alignment.CenterHorizontally) {
        Column(
            Modifier.widthIn(max = 640.dp).fillMaxWidth().padding(PAGE_PADDING),
            verticalArrangement = Arrangement.spacedBy(28.dp),
            content = content,
        )
    }
}

@Composable
private fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Heading(title)
        content()
    }
}

@Composable
private fun ServersSection(model: AppModel) {
    val rows by model.servers.rows.collectAsState()
    Section("My Servers") {
        rows.forEach { row -> ServerCard(model, row) }
        SwarmButton("Add Server", { model.navigator.open(Page.AddServer) }, icon = Icons.Add)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ServerCard(model: AppModel, row: ServerRow) {
    var removing by remember { mutableStateOf(false) }
    fun getCode() {
        model.navigator.open(Page.AddServer)
        if (model.platform.service != null) model.addServer(AddRequest.Swarm)
    }
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Swarm.Surface).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(row.name, style = MaterialTheme.typography.titleMedium)
        val color = when (row.standing) {
            ServerStanding.CONNECTED -> Swarm.Green
            ServerStanding.CHECKING -> Swarm.Muted
            ServerStanding.UNREACHABLE, ServerStanding.REMOVED -> Swarm.Error
        }
        val where = if (row.onThisNetwork) "On this network" else null
        Text(listOfNotNull(row.standing.label, where).joinToString("  •  "), color = color, style = MaterialTheme.typography.labelLarge)
        row.problem?.let { Text(it) }
        if (row.homeOnly && model.platform.service != null) {
            Text("Works on your home network only. To use it away from home as well, add it with a code.", color = Swarm.Muted)
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (row.standing == ServerStanding.UNREACHABLE) SwarmButton("Try again", model::refresh)
            if (row.standing == ServerStanding.REMOVED) SwarmButton("Get a new code", ::getCode)
            if (row.homeOnly && model.platform.service != null) SwarmButton("Use away from home", ::getCode, quiet = true)
            SwarmButton("Remove", { removing = true }, quiet = true, danger = true)
        }
    }
    if (removing) {
        ConfirmDialog(
            title = "Remove ${row.name}?",
            message = "It disappears from this device, and you need a new code to add it again. Your other servers stay.",
            confirm = "Remove",
            onConfirm = {
                removing = false
                model.removeServer(row.fingerprint)
            },
            onDismiss = { removing = false },
        )
    }
}

@Composable
private fun DeviceSection(model: AppModel) {
    val saved by model.saved.deviceName.flow.collectAsState()
    val current = saved.ifBlank { model.platform.device.defaultName }
    var name by rememberSaveable(current) { mutableStateOf(current) }
    Section("This device") {
        OutlinedTextField(
            name,
            { name = it.take(MAX_NAME) },
            Modifier.fillMaxWidth(),
            label = { Text("Device name") },
            supportingText = { Text("Shown in SWARM Server the next time you add a server.") },
            singleLine = true,
            shape = RoundedCornerShape(12.dp),
        )
        SwarmButton("Save", { model.renameDevice(name) }, enabled = name.isNotBlank() && name.trim() != current)
    }
}

private const val MAX_NAME = 60

@Composable
private fun DataSection(model: AppModel) {
    val data by model.saved.data.flow.collectAsState()
    Section("Mobile data") {
        Row(
            Modifier.fillMaxWidth().heightIn(min = TOUCH_TARGET)
                .toggleable(data.originalOnMobileData, role = Role.Switch) { model.saved.data.value = DataSettings(it) },
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Original quality", Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
            Switch(data.originalOnMobileData, onCheckedChange = null)
        }
        Text(
            if (data.originalOnMobileData) {
                "Videos play at full quality on mobile data. This can use many gigabytes and cost extra."
            } else {
                "Videos on mobile data are limited to 720p and 4 Mbps. Original quality can use much more of your data."
            },
            color = if (data.originalOnMobileData) Swarm.AccentHot else Swarm.Muted,
        )
    }
}

@Composable
fun ProblemsPage(model: AppModel) {
    val problems by model.saved.resolvedProblems.flow.collectAsState()
    LaunchedEffect(Unit) { model.reporter.sync() }
    Column {
        PageBar("Resolved problems", { model.back() })
        PageColumn {
            val waiting = problems.filterNot(ResolvedProblem::dismissed)
            if (waiting.isEmpty()) Text("Problems you report show up here once they are resolved.", color = Swarm.Muted)
            waiting.forEach { problem ->
                Section(problem.title ?: "Resolved") {
                    problem.comments?.let { Text(it) }
                    Text("You reported: ${problem.message}", color = Swarm.Muted)
                    Text("Resolved on ${problem.serverName}", color = Swarm.Muted)
                    SwarmButton("Dismiss", { model.reporter.dismiss(problem) }, quiet = true)
                }
            }
        }
    }
}

/** Everything about Kid Mode is behind its PIN once it is on. */
@Composable
fun KidModePage(model: AppModel) {
    val settings by model.kidMode.settings.collectAsState()
    val on = settings?.enabled == true
    var pin by remember { mutableStateOf("") }
    var unlocked by remember { mutableStateOf(!on) }
    Column {
        PageBar("Kid Mode", { model.back() })
        PageColumn {
            if (unlocked) {
                KidRulesEditor(model, on, pin)
            } else {
                Text("Enter the PIN to manage Kid Mode.")
                var wrong by remember { mutableStateOf(false) }
                PinField("PIN", pin, "Wrong PIN.".takeIf { wrong }) {
                    pin = it
                    wrong = false
                    if (model.kidMode.isPin(it)) {
                        if (model.kidMode.unlocks(it)) {
                            unlocked = true
                        } else {
                            wrong = true
                            pin = ""
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PinField(label: String, value: String, error: String?, onChange: (String) -> Unit) {
    OutlinedTextField(
        value,
        { text -> onChange(text.filter { it in '0'..'9' }.take(PIN_LENGTH)) },
        Modifier.widthIn(max = 240.dp),
        label = { Text(label) },
        supportingText = error?.let { { Text(it) } },
        isError = error != null,
        singleLine = true,
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
        shape = RoundedCornerShape(12.dp),
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun KidRulesEditor(model: AppModel, on: Boolean, unlockedWith: String) {
    val now = remember { model.kidMode.settings.value }
    var kinds by remember { mutableStateOf(now?.allowedKinds ?: MediaKind.entries.toSet()) }
    var genres by remember { mutableStateOf(now?.allowedGenres) }
    var movieLimit by remember { mutableStateOf(now?.maxMovieRating) }
    var tvLimit by remember { mutableStateOf(now?.maxTvRating) }
    var pin by remember { mutableStateOf("") }
    var again by remember { mutableStateOf("") }
    val choices = Modifier.fillMaxWidth()

    Section("Show") {
        Choices(choices) {
            listOf(MediaKind.MOVIE to "Movies", MediaKind.EPISODE to "Shows", MediaKind.TRACK to "Music").forEach { (kind, label) ->
                Chip(label, kind in kinds, { kinds = if (kind in kinds) kinds - kind else kinds + kind })
            }
        }
        if (kinds.isEmpty()) Text("At least one must stay on.", color = Swarm.Error)
    }
    if (MediaKind.MOVIE in kinds) RatingLimit("Highest movie rating", RatingScale.MOVIE_ORDER, movieLimit) { movieLimit = it }
    if (MediaKind.EPISODE in kinds) RatingLimit("Highest show rating", RatingScale.TV_ORDER, tvLimit) { tvLimit = it }
    if (movieLimit != null || tvLimit != null) Text("Titles without a known US rating are hidden while a limit is set.", color = Swarm.Muted)
    val everyGenre = remember { model.library.allGenres() }
    if (everyGenre.isNotEmpty()) {
        Section("Genres") {
            Text("Choose some to show only those.", color = Swarm.Muted)
            Choices(choices) {
                Chip("All genres", genres == null, { genres = null })
                everyGenre.forEach { genre ->
                    val chosen = genre in genres.orEmpty()
                    Chip(genre, chosen, { genres = (if (chosen) genres.orEmpty() - genre else genres.orEmpty() + genre).ifEmpty { null } })
                }
            }
        }
    }
    val rules = KidRules(kinds, genres, movieLimit, tvLimit)
    if (on) {
        Choices(choices) {
            SwarmButton("Save changes", { if (model.kidMode.changeRules(unlockedWith, rules)) model.back() }, enabled = kinds.isNotEmpty())
            SwarmButton("Turn off Kid Mode", { if (model.kidMode.turnOff(unlockedWith)) model.back() }, quiet = true, danger = true)
        }
    } else {
        Section("Choose a $PIN_LENGTH-digit PIN") {
            PinField("PIN", pin, error = null) { pin = it }
            val differs = again.length == PIN_LENGTH && again != pin
            PinField("PIN again", again, "The two PINs are different.".takeIf { differs }) { again = it }
            Text("You need it to change these settings or turn Kid Mode off.", color = Swarm.Muted)
            SwarmButton(
                "Turn on Kid Mode",
                {
                    model.kidMode.turnOn(pin, rules)
                    model.back()
                },
                enabled = kinds.isNotEmpty() && model.kidMode.isPin(pin) && again == pin,
            )
        }
    }
}

@Composable
private fun RatingLimit(title: String, scale: List<String>, limit: String?, onChoose: (String?) -> Unit) {
    Section(title) {
        Choices(Modifier.fillMaxWidth()) {
            Chip("No limit", limit == null, { onChoose(null) })
            scale.forEach { rating -> Chip(rating, rating == limit, { onChoose(rating) }) }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Choices(modifier: Modifier, content: @Composable () -> Unit) {
    FlowRow(modifier, horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) { content() }
}
