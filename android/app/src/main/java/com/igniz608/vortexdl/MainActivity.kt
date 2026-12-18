package com.igniz608.vortexdl

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.webkit.MimeTypeMap
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.OpenInNew
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import com.igniz608.vortexdl.core.*
import com.igniz608.vortexdl.service.DownloadForegroundService
import com.igniz608.vortexdl.ui.theme.VortexTheme
import kotlinx.coroutines.delay
import java.io.File

class MainActivity : ComponentActivity() {
    private val pendingSharedText = mutableStateOf<String?>(null)

    private val notifPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { _ -> }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val dataDir = File(filesDir, "vortex").apply { mkdirs() }.absolutePath
        val publicDownloads = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        val defaultDlDir = File(publicDownloads, "VortexDL").let { dir ->
            if (dir.mkdirs() || dir.exists()) dir.absolutePath
            else File(getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "VortexDL").apply { mkdirs() }.absolutePath
        }

        VortexBridge.init(applicationContext, dataDir, defaultDlDir)
        AndroidMediaEngine.initAsync(applicationContext)
        requestNotificationPermissionIfNeeded()
        handleIncomingIntent(intent)

        setContent {
            VortexTheme {
                VortexAndroidApp(
                    sharedUrl = pendingSharedText.value,
                    onConsumeSharedUrl = { pendingSharedText.value = null }
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIncomingIntent(intent)
    }

    override fun onStop() {
        VortexBridge.persistState()
        super.onStop()
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED
            ) {
                notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }

    private fun handleIncomingIntent(intent: Intent?) {
        if (intent == null) return
        when (intent.action) {
            Intent.ACTION_SEND -> {
                intent.getStringExtra(Intent.EXTRA_TEXT)?.takeIf { it.isNotBlank() }?.let {
                    pendingSharedText.value = it.trim()
                }
            }
            Intent.ACTION_VIEW -> {
                intent.dataString?.takeIf { it.isNotBlank() }?.let {
                    pendingSharedText.value = it.trim()
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun VortexAndroidApp(
    sharedUrl: String?,
    onConsumeSharedUrl: () -> Unit,
) {
    val context = LocalContext.current
    var selectedTab by remember { mutableIntStateOf(0) }
    var snapshot by remember { mutableStateOf(VortexBridge.fetchSnapshot()) }
    val mediaItems by AndroidMediaEngine.items.collectAsState()
    val combinedDownloads = remember(snapshot.downloads, mediaItems) {
        mediaItems.map { it.toDownloadDto() } + snapshot.downloads
    }
    val combinedActiveCount = snapshot.activeCount + mediaItems.count { it.isActive }
    val combinedSpeedBps = snapshot.totalDownloadBps + mediaItems.filter { it.isActive }.sumOf { it.speedBps }
    var showAddDialog by remember { mutableStateOf(false) }
    var addUrlInput by remember { mutableStateOf("") }
    var addFilenameInput by remember { mutableStateOf("") }
    var addConnections by remember { mutableIntStateOf(8) }
    var deleteTarget by remember { mutableStateOf<DownloadDto?>(null) }

    LaunchedEffect(sharedUrl) {
        if (!sharedUrl.isNullOrBlank()) {
            addUrlInput = AndroidMediaEngine.extractFirstUrl(sharedUrl)
            addFilenameInput = ""
            showAddDialog = true
            onConsumeSharedUrl()
        }
    }

    LaunchedEffect(Unit) {
        while (true) {
            val next = VortexBridge.fetchSnapshot()
            snapshot = next
            if (next.activeCount > 0 || AndroidMediaEngine.activeCount() > 0) {
                DownloadForegroundService.ensureStarted(context)
            }
            delay(500L)
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Column {
                        Text("VortexDL", fontWeight = FontWeight.Bold)
                        Text(
                            text = "$combinedActiveCount ativo(s) • ${formatSpeed(combinedSpeedBps)}",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                },
                actions = {
                    if (selectedTab == 0) {
                        IconButton(onClick = { VortexBridge.pauseAll() }) {
                            Icon(Icons.Default.Pause, contentDescription = "Pausar todos")
                        }
                        IconButton(onClick = {
                            DownloadForegroundService.ensureStarted(context)
                            VortexBridge.resumeAll()
                        }) {
                            Icon(Icons.Default.PlayArrow, contentDescription = "Retomar todos")
                        }
                    }
                }
            )
        },
        floatingActionButton = {
            if (selectedTab == 0) {
                FloatingActionButton(
                    onClick = {
                        addUrlInput = ""
                        addFilenameInput = ""
                        showAddDialog = true
                    },
                    containerColor = MaterialTheme.colorScheme.primary
                ) {
                    Icon(Icons.Default.Add, contentDescription = "Novo download")
                }
            }
        },
        bottomBar = {
            NavigationBar {
                NavigationBarItem(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    icon = { Icon(Icons.Default.Download, contentDescription = null) },
                    label = { Text("Downloads (${combinedDownloads.size})") }
                )
                NavigationBarItem(
                    selected = selectedTab == 1,
                    onClick = { selectedTab = 1 },
                    icon = { Icon(Icons.Default.Link, contentDescription = null) },
                    label = { Text("Grabber (${snapshot.grabbedLinks.size})") }
                )
                NavigationBarItem(
                    selected = selectedTab == 2,
                    onClick = { selectedTab = 2 },
                    icon = { Icon(Icons.Default.Settings, contentDescription = null) },
                    label = { Text("Ajustes") }
                )
            }
        }
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            snapshot.notifications.firstOrNull()?.let { notice ->
                Card(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = notice.message,
                            modifier = Modifier.weight(1f),
                            style = MaterialTheme.typography.bodySmall
                        )
                        IconButton(onClick = { VortexBridge.dismissNotice(notice.id) }) {
                            Icon(Icons.Default.Close, contentDescription = "Fechar aviso")
                        }
                    }
                }
            }

            when (selectedTab) {
                0 -> DownloadsTab(
                    downloads = combinedDownloads,
                    onPause = { id ->
                        if (AndroidMediaEngine.isMediaId(id)) {
                            AndroidMediaEngine.cancelOrRemove(id, false)
                        } else {
                            VortexBridge.pauseDownload(id)
                        }
                    },
                    onResume = { id ->
                        DownloadForegroundService.ensureStarted(context)
                        if (AndroidMediaEngine.isMediaId(id)) {
                            val item = mediaItems.find { it.id == id }
                            if (item != null) {
                                AndroidMediaEngine.cancelOrRemove(id, false)
                                AndroidMediaEngine.startMediaDownload(context, item.url, item.saveDir)
                            }
                        } else {
                            VortexBridge.resumeDownload(id)
                        }
                    },
                    onPriority = { id, delta ->
                        if (!AndroidMediaEngine.isMediaId(id)) {
                            VortexBridge.adjustPriority(id, delta)
                        }
                    },
                    onDeleteRequest = { deleteTarget = it },
                    onOpenFile = { item -> openDownloadedFile(context, item.filePath) }
                )
                1 -> LinkGrabberTab(
                    links = snapshot.grabbedLinks,
                    probing = snapshot.grabberProbing,
                    onProbe = { text -> VortexBridge.probeUrls(text) },
                    onToggle = { id -> VortexBridge.toggleGrabbedSelection(id) },
                    onStartSelected = {
                        DownloadForegroundService.ensureStarted(context)
                        VortexBridge.startSelectedGrabbed()
                        selectedTab = 0
                    },
                    onClear = { VortexBridge.clearGrabber() }
                )
                2 -> SettingsTab()
            }
        }
    }

    if (showAddDialog) {
        AlertDialog(
            onDismissRequest = { showAddDialog = false },
            title = { Text("Novo Download") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = addUrlInput,
                        onValueChange = { addUrlInput = it },
                        label = { Text("URL ou Magnet") },
                        singleLine = false,
                        maxLines = 3,
                        modifier = Modifier.fillMaxWidth()
                    )
                    OutlinedTextField(
                        value = addFilenameInput,
                        onValueChange = { addFilenameInput = it },
                        label = { Text("Nome do arquivo (opcional)") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth()
                    )
                    Text(
                        text = "Conexões: $addConnections",
                        style = MaterialTheme.typography.labelMedium
                    )
                    Slider(
                        value = addConnections.toFloat(),
                        onValueChange = { addConnections = it.toInt().coerceIn(1, 16) },
                        valueRange = 1f..16f,
                        steps = 14
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        val cleaned = AndroidMediaEngine.extractFirstUrl(addUrlInput)
                        if (cleaned.isNotBlank()) {
                            DownloadForegroundService.ensureStarted(context)
                            val hint = addFilenameInput.trim().ifEmpty { null }
                            if (AndroidMediaEngine.isMediaUrl(cleaned)) {
                                val dlDir = VortexBridge.fetchSettings().defaultDownloadDir
                                    .ifBlank {
                                        File(
                                            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
                                            "VortexDL"
                                        ).absolutePath
                                    }
                                AndroidMediaEngine.startMediaDownload(context, cleaned, dlDir, hint)
                            } else {
                                VortexBridge.addDownload(cleaned, hint, null, addConnections)
                            }
                            showAddDialog = false
                        }
                    }
                ) {
                    Text("Baixar")
                }
            },
            dismissButton = {
                TextButton(onClick = { showAddDialog = false }) {
                    Text("Cancelar")
                }
            }
        )
    }

    deleteTarget?.let { target ->
        var deleteFromDisk by remember { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { deleteTarget = null },
            title = { Text("Remover download") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(target.filename, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = deleteFromDisk, onCheckedChange = { deleteFromDisk = it })
                        Text("Excluir arquivo também do armazenamento")
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        if (AndroidMediaEngine.isMediaId(target.id)) {
                            AndroidMediaEngine.cancelOrRemove(target.id, deleteFromDisk)
                        } else {
                            VortexBridge.removeDownload(target.id, deleteFromDisk)
                        }
                        deleteTarget = null
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error)
                ) {
                    Text("Remover")
                }
            },
            dismissButton = {
                TextButton(onClick = { deleteTarget = null }) {
                    Text("Cancelar")
                }
            }
        )
    }
}

@Composable
private fun DownloadsTab(
    downloads: List<DownloadDto>,
    onPause: (String) -> Unit,
    onResume: (String) -> Unit,
    onPriority: (String, Int) -> Unit,
    onDeleteRequest: (DownloadDto) -> Unit,
    onOpenFile: (DownloadDto) -> Unit,
) {
    if (downloads.isEmpty()) {
        Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text(
                text = "Nenhum download na fila.\nToque em + ou compartilhe um link para baixar.",
                color = MaterialTheme.colorScheme.onSurfaceVariant
            )
        }
        return
    }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        items(downloads, key = { it.id }) { item ->
            Card(
                shape = RoundedCornerShape(18.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                elevation = CardDefaults.cardElevation(defaultElevation = 3.dp)
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = item.filename,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )

                    LinearProgressIndicator(
                        progress = { item.progress },
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(8.dp)
                            .clip(RoundedCornerShape(6.dp)),
                        color = if (item.isFinished) MaterialTheme.colorScheme.secondary else MaterialTheme.colorScheme.primary
                    )

                    val sizeText = item.totalBytes?.let {
                        "${formatBytes(item.downloadedBytes)} / ${formatBytes(it)}"
                    } ?: formatBytes(item.downloadedBytes)

                    val meta = buildString {
                        append(sizeText)
                        append(" • ")
                        append(formatSpeed(item.speedBps))
                        append(" • ")
                        append(item.statusLabel)
                        item.etaSecs?.let { eta -> append(" (${eta}s)") }
                    }
                    Text(
                        text = item.error?.let { "Erro: $it" } ?: meta,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (item.error != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.End,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        if (item.isFinished) {
                            TextButton(onClick = { onOpenFile(item) }) {
                                Icon(Icons.AutoMirrored.Filled.OpenInNew, contentDescription = null, modifier = Modifier.size(18.dp))
                                Spacer(Modifier.width(4.dp))
                                Text("Abrir")
                            }
                        } else if (item.isActive) {
                            IconButton(onClick = { onPause(item.id) }) {
                                Icon(
                                    if (AndroidMediaEngine.isMediaId(item.id)) Icons.Default.Stop else Icons.Default.Pause,
                                    contentDescription = if (AndroidMediaEngine.isMediaId(item.id)) "Cancelar" else "Pausar"
                                )
                            }
                        } else {
                            IconButton(onClick = { onResume(item.id) }) {
                                Icon(Icons.Default.PlayArrow, contentDescription = "Retomar")
                            }
                        }

                        if (!AndroidMediaEngine.isMediaId(item.id)) {
                            IconButton(onClick = { onPriority(item.id, 1) }) {
                                Icon(Icons.Default.KeyboardArrowUp, contentDescription = "Aumentar prioridade")
                            }
                            IconButton(onClick = { onPriority(item.id, -1) }) {
                                Icon(Icons.Default.KeyboardArrowDown, contentDescription = "Diminuir prioridade")
                            }
                        }
                        IconButton(onClick = { onDeleteRequest(item) }) {
                            Icon(Icons.Default.DeleteOutline, contentDescription = "Remover")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LinkGrabberTab(
    links: List<GrabbedDto>,
    probing: Boolean,
    onProbe: (String) -> Unit,
    onToggle: (String) -> Unit,
    onStartSelected: () -> Unit,
    onClear: () -> Unit,
) {
    var inputText by remember { mutableStateOf("") }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        OutlinedTextField(
            value = inputText,
            onValueChange = { inputText = it },
            label = { Text("Cole links ou página para analisar") },
            maxLines = 4,
            modifier = Modifier.fillMaxWidth()
        )

        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                onClick = {
                    if (inputText.isNotBlank()) {
                        onProbe(inputText)
                        inputText = ""
                    }
                },
                modifier = Modifier.weight(1f)
            ) {
                Text(if (probing) "Analisando..." else "Analisar Links")
            }
            OutlinedButton(onClick = onStartSelected, enabled = links.any { it.selected }) {
                Text("Baixar")
            }
            OutlinedButton(onClick = onClear, enabled = links.isNotEmpty()) {
                Text("Limpar")
            }
        }

        LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            items(links, key = { it.id }) { link ->
                Card(
                    onClick = { onToggle(link.id) },
                    shape = RoundedCornerShape(14.dp)
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Checkbox(checked = link.selected, onCheckedChange = { onToggle(link.id) })
                        Column(modifier = Modifier.weight(1f)) {
                            Text(link.filename, maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium)
                            Text(
                                text = "${link.category} • ${link.totalBytes?.let(::formatBytes) ?: "Tamanho desconhecido"}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsTab() {
    val context = LocalContext.current
    val mediaState by AndroidMediaEngine.state.collectAsState()
    var settings by remember { mutableStateOf(VortexBridge.fetchSettings()) }
    var downloadDir by remember { mutableStateOf(settings.defaultDownloadDir) }
    var maxConcurrent by remember { mutableIntStateOf(settings.maxConcurrentDownloads) }
    var defaultConns by remember { mutableIntStateOf(settings.defaultConnections) }
    var speedLimit by remember { mutableStateOf(settings.speedLimitKbps.toString()) }
    var savedBanner by remember { mutableStateOf(false) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Card(
            shape = RoundedCornerShape(16.dp),
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Text("Motor de Mídia (yt-dlp + FFmpeg)", fontWeight = FontWeight.SemiBold)
                val statusText = when {
                    mediaState.initializing -> "Inicializando componentes embutidos..."
                    mediaState.ready -> "Pronto • yt-dlp ${mediaState.version ?: "embutido"} + FFmpeg"
                    mediaState.error != null -> "Erro: ${mediaState.error}"
                    else -> "Aguardando inicialização..."
                }
                Text(
                    text = statusText,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (mediaState.error != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant
                )
                mediaState.lastUpdateMessage?.let { msg ->
                    Text(msg, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.secondary)
                }
                OutlinedButton(
                    onClick = { AndroidMediaEngine.updateYtDlp(context) },
                    enabled = !mediaState.updating && !mediaState.initializing
                ) {
                    Text(if (mediaState.updating) "Atualizando..." else "Atualizar yt-dlp")
                }
            }
        }
        OutlinedTextField(
            value = downloadDir,
            onValueChange = { downloadDir = it },
            label = { Text("Pasta padrão de downloads") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth()
        )

        Text("Downloads simultâneos: $maxConcurrent")
        Slider(
            value = maxConcurrent.toFloat(),
            onValueChange = { maxConcurrent = it.toInt().coerceIn(1, 10) },
            valueRange = 1f..10f,
            steps = 8
        )

        Text("Conexões por arquivo: $defaultConns")
        Slider(
            value = defaultConns.toFloat(),
            onValueChange = { defaultConns = it.toInt().coerceIn(1, 16) },
            valueRange = 1f..16f,
            steps = 14
        )

        OutlinedTextField(
            value = speedLimit,
            onValueChange = { speedLimit = it.filter(Char::isDigit) },
            label = { Text("Limite global de velocidade (KB/s, 0 = ilimitado)") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth()
        )

        Button(
            onClick = {
                val updated = settings.copy(
                    defaultDownloadDir = downloadDir,
                    maxConcurrentDownloads = maxConcurrent,
                    defaultConnections = defaultConns,
                    speedLimitKbps = speedLimit.toLongOrNull() ?: 0L,
                )
                savedBanner = VortexBridge.saveSettings(updated)
                settings = updated
            },
            modifier = Modifier.fillMaxWidth()
        ) {
            Text("Salvar configurações")
        }

        if (savedBanner) {
            Text("Configurações salvas!", color = MaterialTheme.colorScheme.secondary)
        }
    }
}

private fun openDownloadedFile(context: android.content.Context, path: String) {
    val file = File(path)
    if (!file.exists()) return
    runCatching {
        val uri: Uri = FileProvider.getUriForFile(
            context,
            "${context.packageName}.fileprovider",
            file
        )
        val ext = file.extension.lowercase()
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
        val intent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, mime)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        context.startActivity(Intent.createChooser(intent, "Abrir com"))
    }
}
