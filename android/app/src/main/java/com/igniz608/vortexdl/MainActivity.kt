package com.igniz608.vortexdl

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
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

private data class PendingDownloadStart(
    val url: String,
    val filenameHint: String?,
    val connections: Int,
    val quality: MediaQuality,
    val isMedia: Boolean,
    val saveDir: String,
    val suggestedRename: String,
)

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
        if (AppPrefs.getAutoUpdate(applicationContext)) {
            AndroidUpdater.checkForUpdates(applicationContext, autoDownload = true)
        }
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
        setIntent(intent)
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

@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class)
@Composable
fun VortexAndroidApp(
    sharedUrl: String?,
    onConsumeSharedUrl: () -> Unit,
) {
    val context = LocalContext.current

    var appLang by remember { mutableStateOf(AppPrefs.getLang(context)) }
    val strings = remember(appLang) { AppStrings(appLang.resolve()) }

    var selectedTab by remember { mutableIntStateOf(0) }
    var snapshot by remember { mutableStateOf(VortexBridge.fetchSnapshot()) }
    val mediaItems by AndroidMediaEngine.items.collectAsState()
    val compressJobs by VideoCompressor.jobs.collectAsState()
    val combinedDownloads = remember(snapshot.downloads, mediaItems, compressJobs) {
        compressJobs.map { it.toDownloadDto() } + mediaItems.map { it.toDownloadDto() } + snapshot.downloads
    }
    val combinedActiveCount = snapshot.activeCount + mediaItems.count { it.isActive } + compressJobs.count { it.isActive }
    val combinedSpeedBps = snapshot.totalDownloadBps + mediaItems.filter { it.isActive }.sumOf { it.speedBps }

    var showAddDialog by remember { mutableStateOf(false) }
    var addUrlInput by remember { mutableStateOf("") }
    var addFilenameInput by remember { mutableStateOf("") }
    var addConnections by remember { mutableIntStateOf(8) }
    var selectedQuality by remember { mutableStateOf(AppPrefs.getDefaultQuality(context)) }
    var rememberQualityChoice by remember { mutableStateOf(false) }

    var duplicatePrompt by remember { mutableStateOf<PendingDownloadStart?>(null) }
    var selectedIds by remember { mutableStateOf<Set<String>>(emptySet()) }
    var deleteTargets by remember { mutableStateOf<List<DownloadDto>>(emptyList()) }
    var compressTargets by remember { mutableStateOf<List<File>>(emptyList()) }

    fun resolveDefaultDownloadDir(): String {
        return VortexBridge.fetchSettings().defaultDownloadDir.ifBlank {
            File(
                Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
                "VortexDL"
            ).absolutePath
        }
    }

    fun executeDownload(
        url: String,
        filenameHint: String?,
        connections: Int,
        quality: MediaQuality,
        isMedia: Boolean,
        saveDir: String,
        replaceExisting: Boolean,
    ) {
        DownloadForegroundService.ensureStarted(context)
        if (isMedia) {
            AndroidMediaEngine.startMediaDownload(
                context = context,
                rawUrl = url,
                saveDir = saveDir,
                filenameHint = filenameHint,
                quality = quality,
                replaceExisting = replaceExisting,
            )
        } else {
            if (replaceExisting && !filenameHint.isNullOrBlank()) {
                runCatching { File(saveDir, filenameHint).delete() }
            }
            VortexBridge.addDownload(url, filenameHint, saveDir, connections)
        }
    }

    fun requestStartDownload(
        rawUrl: String,
        filenameHint: String?,
        connections: Int,
        quality: MediaQuality,
    ) {
        val cleaned = AndroidMediaEngine.extractFirstUrl(rawUrl)
        if (cleaned.isBlank()) return
        val isMedia = AndroidMediaEngine.isMediaUrl(cleaned)
        val saveDir = resolveDefaultDownloadDir()

        val guessedName = filenameHint?.trim()?.takeIf { it.isNotEmpty() }
            ?: cleaned.substringAfterLast('/').substringBefore('?').takeIf { it.isNotBlank() && it.contains('.') }

        val existingFile = guessedName?.let { File(saveDir, it) }?.takeIf { it.exists() }
        val existingItem = combinedDownloads.firstOrNull {
            it.url == cleaned || (!guessedName.isNullOrBlank() && it.filename.equals(guessedName, ignoreCase = true))
        }

        if (existingFile != null || existingItem != null) {
            val baseName = guessedName ?: existingItem?.filename ?: "download"
            val renamed = suggestUniqueName(saveDir, baseName)
            duplicatePrompt = PendingDownloadStart(
                url = cleaned,
                filenameHint = filenameHint,
                connections = connections,
                quality = quality,
                isMedia = isMedia,
                saveDir = saveDir,
                suggestedRename = renamed,
            )
        } else {
            executeDownload(
                url = cleaned,
                filenameHint = filenameHint,
                connections = connections,
                quality = quality,
                isMedia = isMedia,
                saveDir = saveDir,
                replaceExisting = false,
            )
        }
    }

    LaunchedEffect(sharedUrl) {
        if (!sharedUrl.isNullOrBlank()) {
            val cleaned = AndroidMediaEngine.extractFirstUrl(sharedUrl)
            val isMedia = AndroidMediaEngine.isMediaUrl(cleaned)
            val alwaysAsk = AppPrefs.getAlwaysAskQuality(context)
            if (isMedia && !alwaysAsk) {
                requestStartDownload(
                    rawUrl = cleaned,
                    filenameHint = null,
                    connections = 8,
                    quality = AppPrefs.getDefaultQuality(context),
                )
                selectedTab = 0
                Toast.makeText(context, "Download iniciado (${AppPrefs.getDefaultQuality(context).label(strings.lang)})", Toast.LENGTH_SHORT).show()
            } else {
                addUrlInput = cleaned
                addFilenameInput = ""
                selectedQuality = AppPrefs.getDefaultQuality(context)
                rememberQualityChoice = false
                showAddDialog = true
            }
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

    // Keep selectedIds clean if items were removed
    LaunchedEffect(combinedDownloads) {
        val validIds = combinedDownloads.map { it.id }.toSet()
        if (selectedIds.any { it !in validIds }) {
            selectedIds = selectedIds.intersect(validIds)
        }
    }

    val isSelectionMode = selectedIds.isNotEmpty() && selectedTab == 0

    Scaffold(
        topBar = {
            if (isSelectionMode) {
                val selectedItems = combinedDownloads.filter { it.id in selectedIds }
                TopAppBar(
                    navigationIcon = {
                        IconButton(onClick = { selectedIds = emptySet() }) {
                            Icon(Icons.Default.Close, contentDescription = strings.cancel)
                        }
                    },
                    title = {
                        Text("${selectedItems.size} ${strings.selected}", fontWeight = FontWeight.SemiBold)
                    },
                    actions = {
                        IconButton(onClick = {
                            selectedIds = if (selectedIds.size == combinedDownloads.size) {
                                emptySet()
                            } else {
                                combinedDownloads.map { it.id }.toSet()
                            }
                        }) {
                            Icon(Icons.Default.SelectAll, contentDescription = strings.selectAll)
                        }
                        IconButton(onClick = {
                            val files = selectedItems.mapNotNull { File(it.filePath).takeIf(File::exists) }
                            if (files.isEmpty()) {
                                Toast.makeText(context, "Nenhum arquivo concluído selecionado.", Toast.LENGTH_SHORT).show()
                            } else {
                                shareFiles(context, files)
                            }
                        }) {
                            Icon(Icons.Default.Share, contentDescription = strings.share)
                        }
                        IconButton(onClick = {
                            val videos = selectedItems
                                .map { File(it.filePath) }
                                .filter { VideoCompressor.isVideoFile(it) }
                            if (videos.isEmpty()) {
                                Toast.makeText(
                                    context,
                                    "Selecione um vídeo concluído (.mp4, .mkv, .mov, .webm...).",
                                    Toast.LENGTH_SHORT
                                ).show()
                            } else {
                                compressTargets = videos
                            }
                        }) {
                            Icon(Icons.Default.Compress, contentDescription = strings.compress)
                        }
                        IconButton(onClick = { deleteTargets = selectedItems }) {
                            Icon(Icons.Default.DeleteOutline, contentDescription = strings.delete)
                        }
                    }
                )
            } else {
                TopAppBar(
                    title = {
                        Column {
                            Text("VortexDL", fontWeight = FontWeight.Bold)
                            Text(
                                text = "$combinedActiveCount ${strings.active} • ${formatSpeed(combinedSpeedBps)}",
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
            }
        },
        floatingActionButton = {
            if (selectedTab == 0 && !isSelectionMode) {
                FloatingActionButton(
                    onClick = {
                        addUrlInput = ""
                        addFilenameInput = ""
                        selectedQuality = AppPrefs.getDefaultQuality(context)
                        rememberQualityChoice = false
                        showAddDialog = true
                    },
                    containerColor = MaterialTheme.colorScheme.primary
                ) {
                    Icon(Icons.Default.Add, contentDescription = strings.newDownload)
                }
            }
        },
        bottomBar = {
            NavigationBar {
                NavigationBarItem(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    icon = { Icon(Icons.Default.Download, contentDescription = null) },
                    label = { Text("${strings.downloads} (${combinedDownloads.size})") }
                )
                NavigationBarItem(
                    selected = selectedTab == 1,
                    onClick = {
                        selectedIds = emptySet()
                        selectedTab = 1
                    },
                    icon = { Icon(Icons.Default.Link, contentDescription = null) },
                    label = { Text("${strings.grabber} (${snapshot.grabbedLinks.size})") }
                )
                NavigationBarItem(
                    selected = selectedTab == 2,
                    onClick = {
                        selectedIds = emptySet()
                        selectedTab = 2
                    },
                    icon = { Icon(Icons.Default.Settings, contentDescription = null) },
                    label = { Text(strings.settings) }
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
                            Icon(Icons.Default.Close, contentDescription = strings.cancel)
                        }
                    }
                }
            }

            when (selectedTab) {
                0 -> DownloadsTab(
                    downloads = combinedDownloads,
                    strings = strings,
                    selectedIds = selectedIds,
                    onToggleSelect = { id ->
                        selectedIds = if (id in selectedIds) selectedIds - id else selectedIds + id
                    },
                    onPause = { id ->
                        when {
                            VideoCompressor.isCompressId(id) -> VideoCompressor.cancelOrRemove(id, false)
                            AndroidMediaEngine.isMediaId(id) -> AndroidMediaEngine.cancelOrRemove(id, false)
                            else -> VortexBridge.pauseDownload(id)
                        }
                    },
                    onResume = { id ->
                        DownloadForegroundService.ensureStarted(context)
                        if (AndroidMediaEngine.isMediaId(id)) {
                            val item = mediaItems.find { it.id == id }
                            if (item != null) {
                                AndroidMediaEngine.cancelOrRemove(id, false)
                                AndroidMediaEngine.startMediaDownload(
                                    context,
                                    item.url,
                                    item.saveDir,
                                    quality = AppPrefs.getDefaultQuality(context)
                                )
                            }
                        } else if (!VideoCompressor.isCompressId(id)) {
                            VortexBridge.resumeDownload(id)
                        }
                    },
                    onPriority = { id, delta ->
                        if (!AndroidMediaEngine.isMediaId(id) && !VideoCompressor.isCompressId(id)) {
                            VortexBridge.adjustPriority(id, delta)
                        }
                    },
                    onDeleteRequest = { deleteTargets = listOf(it) },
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
                2 -> SettingsTab(
                    strings = strings,
                    currentLang = appLang,
                    onLanguageChange = { lang ->
                        appLang = lang
                        AppPrefs.setLang(context, lang)
                    }
                )
            }
        }
    }

    if (showAddDialog) {
        val cleanedPreview = AndroidMediaEngine.extractFirstUrl(addUrlInput)
        val isMediaInput = cleanedPreview.isNotBlank() && AndroidMediaEngine.isMediaUrl(cleanedPreview)

        AlertDialog(
            onDismissRequest = { showAddDialog = false },
            title = { Text(strings.newDownload) },
            text = {
                Column(
                    modifier = Modifier.verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    OutlinedTextField(
                        value = addUrlInput,
                        onValueChange = { addUrlInput = it },
                        label = { Text(strings.urlOrMagnet) },
                        singleLine = false,
                        maxLines = 3,
                        modifier = Modifier.fillMaxWidth()
                    )
                    OutlinedTextField(
                        value = addFilenameInput,
                        onValueChange = { addFilenameInput = it },
                        label = { Text(strings.filenameOptional) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth()
                    )

                    if (isMediaInput) {
                        Text(strings.quality, style = MaterialTheme.typography.labelLarge)
                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            MediaQuality.entries.forEach { q ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .combinedClickable(onClick = { selectedQuality = q }),
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    RadioButton(
                                        selected = selectedQuality == q,
                                        onClick = { selectedQuality = q }
                                    )
                                    Text(q.label(strings.lang), style = MaterialTheme.typography.bodyMedium)
                                }
                            }
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .combinedClickable(onClick = { rememberQualityChoice = !rememberQualityChoice }),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Checkbox(
                                checked = rememberQualityChoice,
                                onCheckedChange = { rememberQualityChoice = it }
                            )
                            Text(strings.rememberQuality, style = MaterialTheme.typography.bodySmall)
                        }
                    } else {
                        Text(
                            text = "${strings.connections}: $addConnections",
                            style = MaterialTheme.typography.labelMedium
                        )
                        Slider(
                            value = addConnections.toFloat(),
                            onValueChange = { addConnections = it.toInt().coerceIn(1, 16) },
                            valueRange = 1f..16f,
                            steps = 14
                        )
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        if (isMediaInput && rememberQualityChoice) {
                            AppPrefs.setDefaultQuality(context, selectedQuality)
                            AppPrefs.setAlwaysAskQuality(context, false)
                        }
                        requestStartDownload(
                            rawUrl = addUrlInput,
                            filenameHint = addFilenameInput.trim().ifEmpty { null },
                            connections = addConnections,
                            quality = selectedQuality,
                        )
                        showAddDialog = false
                    }
                ) {
                    Text(strings.download)
                }
            },
            dismissButton = {
                TextButton(onClick = { showAddDialog = false }) {
                    Text(strings.cancel)
                }
            }
        )
    }

    duplicatePrompt?.let { dup ->
        AlertDialog(
            onDismissRequest = { duplicatePrompt = null },
            title = { Text(strings.duplicateTitle) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(strings.duplicateDesc)
                    Text(
                        text = "→ ${dup.suggestedRename}",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.secondary
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        executeDownload(
                            url = dup.url,
                            filenameHint = dup.suggestedRename.substringBeforeLast('.').takeIf { dup.isMedia } ?: dup.suggestedRename,
                            connections = dup.connections,
                            quality = dup.quality,
                            isMedia = dup.isMedia,
                            saveDir = dup.saveDir,
                            replaceExisting = false,
                        )
                        duplicatePrompt = null
                    }
                ) {
                    Text(strings.rename)
                }
            },
            dismissButton = {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    TextButton(onClick = { duplicatePrompt = null }) {
                        Text(strings.cancel)
                    }
                    OutlinedButton(
                        onClick = {
                            executeDownload(
                                url = dup.url,
                                filenameHint = dup.filenameHint,
                                connections = dup.connections,
                                quality = dup.quality,
                                isMedia = dup.isMedia,
                                saveDir = dup.saveDir,
                                replaceExisting = true,
                            )
                            duplicatePrompt = null
                        }
                    ) {
                        Text(strings.replace)
                    }
                }
            }
        )
    }

    if (compressTargets.isNotEmpty()) {
        var chosenPreset by remember { mutableStateOf(SocialPreset.WHATSAPP) }
        var sliderRatio by remember { mutableFloatStateOf(0.55f) }
        var chosenCodec by remember { mutableStateOf(AndroidCompressionCodec.H264) }
        var probedDurationSecs by remember(compressTargets) { mutableStateOf<Double?>(null) }

        val totalOriginalBytes = remember(compressTargets) { compressTargets.sumOf { it.length() } }
        val firstFile = compressTargets.first()

        LaunchedEffect(firstFile) {
            if (compressTargets.size == 1) {
                probedDurationSecs = VideoCompressor.probeDurationSecs(context, firstFile)
            }
        }

        val plan = remember(totalOriginalBytes, probedDurationSecs, chosenPreset, sliderRatio, chosenCodec) {
            VideoCompressor.estimatePlan(totalOriginalBytes, probedDurationSecs, chosenPreset, sliderRatio, chosenCodec)
        }
        val savedPct = if (totalOriginalBytes > 0L) {
            (((totalOriginalBytes - plan.estimatedBytes).toDouble() / totalOriginalBytes.toDouble()) * 100.0).toInt().coerceAtLeast(0)
        } else 0

        AlertDialog(
            onDismissRequest = { compressTargets = emptyList() },
            title = { Text(strings.compress) },
            text = {
                Column(
                    modifier = Modifier.verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text(
                        text = if (compressTargets.size == 1) firstFile.name
                        else "${compressTargets.size} vídeo(s)",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis
                    )

                    // Estimated final size summary card
                    Card(
                        shape = RoundedCornerShape(12.dp),
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(10.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp)
                        ) {
                            Text(
                                text = "Tamanho estimado",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                            Text(
                                text = "${formatBytes(totalOriginalBytes)} → ~${formatBytes(plan.estimatedBytes)} (-$savedPct%)",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Bold,
                                color = MaterialTheme.colorScheme.secondary
                            )
                            val presetCap = chosenPreset.maxBytes
                            val capNote = when {
                                presetCap != null && totalOriginalBytes <= presetCap ->
                                    "Já cabe no limite do ${chosenPreset.label} • mantendo máxima nitidez"
                                plan.targetVideoKbps != null ->
                                    "Bitrate alvo: ~${plan.targetVideoKbps} kbps • ${plan.codec.ffmpegCodec}"
                                else ->
                                    "CRF ${plan.crf} • ${plan.codec.ffmpegCodec}"
                            }
                            Text(
                                text = capNote,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                    }

                    Text("Preset / Rede social", style = MaterialTheme.typography.labelLarge)
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        SocialPreset.entries.forEach { preset ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .combinedClickable(onClick = { chosenPreset = preset }),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                RadioButton(selected = chosenPreset == preset, onClick = { chosenPreset = preset })
                                Column {
                                    Text(preset.label, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                                    Text(preset.subtitle, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                    }

                    if (chosenPreset == SocialPreset.CUSTOM) {
                        Text(
                            text = "Tamanho alvo: ${(sliderRatio * 100).toInt()}% do original",
                            style = MaterialTheme.typography.labelMedium
                        )
                        Slider(
                            value = sliderRatio,
                            onValueChange = { sliderRatio = it },
                            valueRange = 0.15f..0.95f
                        )
                        Text("Codec", style = MaterialTheme.typography.labelLarge)
                        AndroidCompressionCodec.entries.forEach { cdc ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .combinedClickable(onClick = { chosenCodec = cdc }),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                RadioButton(selected = chosenCodec == cdc, onClick = { chosenCodec = cdc })
                                Text(cdc.label, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        DownloadForegroundService.ensureStarted(context)
                        VideoCompressor.compressVideos(context, compressTargets, chosenPreset, sliderRatio, chosenCodec)
                        selectedIds = emptySet()
                        compressTargets = emptyList()
                    }
                ) {
                    Text("Comprimir")
                }
            },
            dismissButton = {
                TextButton(onClick = { compressTargets = emptyList() }) {
                    Text(strings.cancel)
                }
            }
        )
    }

    if (deleteTargets.isNotEmpty()) {
        var deleteFromDisk by remember { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { deleteTargets = emptyList() },
            title = { Text(strings.removeDownload) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (deleteTargets.size == 1) {
                        Text(deleteTargets.first().filename, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    } else {
                        Text("${deleteTargets.size} ${strings.selected}")
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = deleteFromDisk, onCheckedChange = { deleteFromDisk = it })
                        Text(strings.deleteFromDisk)
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        deleteTargets.forEach { target ->
                            when {
                                VideoCompressor.isCompressId(target.id) -> VideoCompressor.cancelOrRemove(target.id, deleteFromDisk)
                                AndroidMediaEngine.isMediaId(target.id) -> AndroidMediaEngine.cancelOrRemove(target.id, deleteFromDisk)
                                else -> VortexBridge.removeDownload(target.id, deleteFromDisk)
                            }
                        }
                        selectedIds = selectedIds - deleteTargets.map { it.id }.toSet()
                        deleteTargets = emptyList()
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error)
                ) {
                    Text(strings.delete)
                }
            },
            dismissButton = {
                TextButton(onClick = { deleteTargets = emptyList() }) {
                    Text(strings.cancel)
                }
            }
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DownloadsTab(
    downloads: List<DownloadDto>,
    strings: AppStrings,
    selectedIds: Set<String>,
    onToggleSelect: (String) -> Unit,
    onPause: (String) -> Unit,
    onResume: (String) -> Unit,
    onPriority: (String, Int) -> Unit,
    onDeleteRequest: (DownloadDto) -> Unit,
    onOpenFile: (DownloadDto) -> Unit,
) {
    val inSelectionMode = selectedIds.isNotEmpty()
    if (downloads.isEmpty()) {
        Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text(
                text = strings.emptyQueue,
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
            val isSelected = item.id in selectedIds
            Card(
                modifier = Modifier
                    .fillMaxWidth()
                    .combinedClickable(
                        onClick = {
                            if (inSelectionMode) {
                                onToggleSelect(item.id)
                            } else if (item.isFinished) {
                                onOpenFile(item)
                            }
                        },
                        onLongClick = { onToggleSelect(item.id) }
                    ),
                shape = RoundedCornerShape(18.dp),
                colors = CardDefaults.cardColors(
                    containerColor = if (isSelected) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surface
                ),
                elevation = CardDefaults.cardElevation(defaultElevation = 3.dp)
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (inSelectionMode) {
                            Checkbox(
                                checked = isSelected,
                                onCheckedChange = { onToggleSelect(item.id) },
                                modifier = Modifier.padding(end = 6.dp)
                            )
                        }
                        Text(
                            text = item.filename,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                    }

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

                    if (!inSelectionMode) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.End,
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            if (item.isFinished) {
                                TextButton(onClick = { onOpenFile(item) }) {
                                    Icon(Icons.AutoMirrored.Filled.OpenInNew, contentDescription = null, modifier = Modifier.size(18.dp))
                                    Spacer(Modifier.width(4.dp))
                                    Text(strings.open)
                                }
                            } else if (item.isActive) {
                                IconButton(onClick = { onPause(item.id) }) {
                                    Icon(
                                        if (AndroidMediaEngine.isMediaId(item.id) || VideoCompressor.isCompressId(item.id)) Icons.Default.Stop else Icons.Default.Pause,
                                        contentDescription = "Pausar"
                                    )
                                }
                            } else if (!VideoCompressor.isCompressId(item.id)) {
                                IconButton(onClick = { onResume(item.id) }) {
                                    Icon(Icons.Default.PlayArrow, contentDescription = "Retomar")
                                }
                            }

                            if (!AndroidMediaEngine.isMediaId(item.id) && !VideoCompressor.isCompressId(item.id)) {
                                IconButton(onClick = { onPriority(item.id, 1) }) {
                                    Icon(Icons.Default.KeyboardArrowUp, contentDescription = "Aumentar prioridade")
                                }
                                IconButton(onClick = { onPriority(item.id, -1) }) {
                                    Icon(Icons.Default.KeyboardArrowDown, contentDescription = "Diminuir prioridade")
                                }
                            }
                            IconButton(onClick = { onDeleteRequest(item) }) {
                                Icon(Icons.Default.DeleteOutline, contentDescription = strings.delete)
                            }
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
private fun SettingsTab(
    strings: AppStrings,
    currentLang: AppLang,
    onLanguageChange: (AppLang) -> Unit,
) {
    val context = LocalContext.current
    val mediaState by AndroidMediaEngine.state.collectAsState()
    val updateState by AndroidUpdater.state.collectAsState()

    var settings by remember { mutableStateOf(VortexBridge.fetchSettings()) }
    var downloadDir by remember { mutableStateOf(settings.defaultDownloadDir) }
    var maxConcurrent by remember { mutableIntStateOf(settings.maxConcurrentDownloads) }
    var defaultConns by remember { mutableIntStateOf(settings.defaultConnections) }
    var speedLimit by remember { mutableStateOf(settings.speedLimitKbps.toString()) }
    var autoUpdate by remember { mutableStateOf(AppPrefs.getAutoUpdate(context)) }
    var defaultQuality by remember { mutableStateOf(AppPrefs.getDefaultQuality(context)) }
    var alwaysAskQuality by remember { mutableStateOf(AppPrefs.getAlwaysAskQuality(context)) }
    var langMenuExpanded by remember { mutableStateOf(false) }
    var qualityMenuExpanded by remember { mutableStateOf(false) }
    var savedBanner by remember { mutableStateOf(false) }

    val folderPicker = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocumentTree()
    ) { uri: Uri? ->
        if (uri != null) {
            val resolved = resolveTreeUriToPath(uri)
            if (resolved != null) {
                downloadDir = resolved
                savedBanner = false
            } else {
                Toast.makeText(context, "Pasta selecionada não suporta escrita direta; digite o caminho.", Toast.LENGTH_LONG).show()
            }
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        // Updater Card
        Card(
            shape = RoundedCornerShape(16.dp),
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Text(strings.updaterTitle, fontWeight = FontWeight.SemiBold)
                Text(
                    text = "v${AndroidUpdater.getCurrentVersion(context)}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(strings.autoUpdate, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                    Switch(
                        checked = autoUpdate,
                        onCheckedChange = {
                            autoUpdate = it
                            AppPrefs.setAutoUpdate(context, it)
                        }
                    )
                }
                if (updateState.downloading) {
                    LinearProgressIndicator(
                        progress = { updateState.downloadProgress },
                        modifier = Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(4.dp))
                    )
                }
                updateState.message?.let { msg ->
                    Text(msg, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.secondary)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        onClick = { AndroidUpdater.checkForUpdates(context, autoDownload = false) },
                        enabled = !updateState.checking && !updateState.downloading
                    ) {
                        Text(strings.checkUpdate)
                    }
                    if (!updateState.apkUrl.isNullOrBlank()) {
                        Button(
                            onClick = { AndroidUpdater.downloadAndInstall(context) },
                            enabled = !updateState.downloading
                        ) {
                            Text(strings.installUpdate)
                        }
                    }
                }
            }
        }

        // Media Engine Card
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
                Text(strings.mediaEngine, fontWeight = FontWeight.SemiBold)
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
                    Text(if (mediaState.updating) "Atualizando..." else strings.updateYtDlp)
                }
            }
        }

        // Language & Quality Card
        Card(
            shape = RoundedCornerShape(16.dp),
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(strings.language, fontWeight = FontWeight.Medium)
                    Box {
                        OutlinedButton(onClick = { langMenuExpanded = true }) {
                            Text(currentLang.label)
                        }
                        DropdownMenu(expanded = langMenuExpanded, onDismissRequest = { langMenuExpanded = false }) {
                            AppLang.entries.forEach { lang ->
                                DropdownMenuItem(
                                    text = { Text(lang.label) },
                                    onClick = {
                                        onLanguageChange(lang)
                                        langMenuExpanded = false
                                    }
                                )
                            }
                        }
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(strings.quality, fontWeight = FontWeight.Medium)
                    Box {
                        OutlinedButton(onClick = { qualityMenuExpanded = true }) {
                            Text(defaultQuality.label(strings.lang))
                        }
                        DropdownMenu(expanded = qualityMenuExpanded, onDismissRequest = { qualityMenuExpanded = false }) {
                            MediaQuality.entries.forEach { q ->
                                DropdownMenuItem(
                                    text = { Text(q.label(strings.lang)) },
                                    onClick = {
                                        defaultQuality = q
                                        AppPrefs.setDefaultQuality(context, q)
                                        qualityMenuExpanded = false
                                    }
                                )
                            }
                        }
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(strings.askQualityEveryTime, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                    Switch(
                        checked = alwaysAskQuality,
                        onCheckedChange = {
                            alwaysAskQuality = it
                            AppPrefs.setAlwaysAskQuality(context, it)
                        }
                    )
                }
            }
        }

        // Download Folder with SAF Picker
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            OutlinedTextField(
                value = downloadDir,
                onValueChange = { downloadDir = it },
                label = { Text(strings.defaultFolder) },
                singleLine = true,
                modifier = Modifier.weight(1f)
            )
            Button(onClick = { folderPicker.launch(null) }) {
                Text(strings.browse)
            }
        }

        Text("${strings.maxConcurrent}: $maxConcurrent")
        Slider(
            value = maxConcurrent.toFloat(),
            onValueChange = { maxConcurrent = it.toInt().coerceIn(1, 10) },
            valueRange = 1f..10f,
            steps = 8
        )

        Text("${strings.connsPerFile}: $defaultConns")
        Slider(
            value = defaultConns.toFloat(),
            onValueChange = { defaultConns = it.toInt().coerceIn(1, 16) },
            valueRange = 1f..16f,
            steps = 14
        )

        OutlinedTextField(
            value = speedLimit,
            onValueChange = { speedLimit = it.filter(Char::isDigit) },
            label = { Text(strings.speedLimit) },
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
            Text(strings.saveSettings)
        }

        if (savedBanner) {
            Text(strings.saved, color = MaterialTheme.colorScheme.secondary)
        }
    }
}

private fun resolveTreeUriToPath(uri: Uri): String? {
    val docId = runCatching { android.provider.DocumentsContract.getTreeDocumentId(uri) }.getOrNull() ?: return null
    val parts = docId.split(":")
    if (parts.size == 2 && parts[0].equals("primary", ignoreCase = true)) {
        return "${Environment.getExternalStorageDirectory().absolutePath}/${parts[1]}"
    }
    return null
}

private fun suggestUniqueName(dir: String, baseName: String): String {
    val dot = baseName.lastIndexOf('.')
    val stem = if (dot > 0) baseName.substring(0, dot) else baseName
    val ext = if (dot > 0) baseName.substring(dot) else ""
    var idx = 1
    while (File(dir, "$stem ($idx)$ext").exists()) {
        idx++
    }
    return "$stem ($idx)$ext"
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

private fun shareFiles(context: android.content.Context, files: List<File>) {
    runCatching {
        val uris = ArrayList<Uri>(files.map { file ->
            FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        })
        val intent = if (uris.size == 1) {
            val ext = files.first().extension.lowercase()
            val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
            Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uris.first())
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        } else {
            Intent(Intent.ACTION_SEND_MULTIPLE).apply {
                type = "*/*"
                putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        }
        context.startActivity(Intent.createChooser(intent, "Compartilhar"))
    }
}
