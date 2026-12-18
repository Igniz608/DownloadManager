package com.igniz608.vortexdl.core

import android.content.Context
import android.util.Log
import com.yausername.ffmpeg.FFmpeg
import com.yausername.youtubedl_android.YoutubeDL
import com.yausername.youtubedl_android.YoutubeDLRequest
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.io.File
import java.util.UUID

data class MediaEngineState(
    val initializing: Boolean = false,
    val ready: Boolean = false,
    val version: String? = null,
    val error: String? = null,
    val updating: Boolean = false,
    val lastUpdateMessage: String? = null,
)

data class MediaDownloadItem(
    val id: String,
    val url: String,
    val filename: String,
    val saveDir: String,
    val filePath: String = "",
    val progress: Float = 0f,
    val status: String = "downloading",
    val statusLabel: String = "Preparando...",
    val error: String? = null,
    val etaSecs: Long? = null,
    val speedBps: Long = 0L,
    val downloadedBytes: Long = 0L,
    val totalBytes: Long? = null,
    val isActive: Boolean = true,
    val isFinished: Boolean = false,
) {
    fun toDownloadDto(): DownloadDto = DownloadDto(
        id = id,
        filename = filename,
        url = url,
        kind = "media",
        status = status,
        statusLabel = statusLabel,
        error = error,
        totalBytes = totalBytes,
        downloadedBytes = downloadedBytes,
        speedBps = speedBps,
        etaSecs = etaSecs,
        saveDir = saveDir,
        filePath = filePath,
        priority = 0,
        connections = 1,
        isActive = isActive,
        isFinished = isFinished,
        overrideProgress = progress,
    )
}

object AndroidMediaEngine {
    private const val TAG = "AndroidMediaEngine"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val _state = MutableStateFlow(MediaEngineState())
    val state: StateFlow<MediaEngineState> = _state.asStateFlow()

    private val _items = MutableStateFlow<List<MediaDownloadItem>>(emptyList())
    val items: StateFlow<List<MediaDownloadItem>> = _items.asStateFlow()

    @Volatile
    private var initStarted = false

    private val mediaHosts = listOf(
        "x.com",
        "twitter.com",
        "fxtwitter.com",
        "vxtwitter.com",
        "t.co",
        "youtube.com",
        "youtu.be",
        "music.youtube.com",
        "instagram.com",
        "tiktok.com",
        "vm.tiktok.com",
        "vt.tiktok.com",
        "reddit.com",
        "v.redd.it",
        "facebook.com",
        "fb.watch",
        "twitch.tv",
        "clips.twitch.tv",
        "vimeo.com",
        "dailymotion.com",
        "soundcloud.com",
        "threads.net",
        "bsky.app",
        "rumble.com",
        "kick.com",
        "bilibili.com",
        "streamable.com",
        "pinterest.com",
        "pin.it",
    )

    private val urlRegex = Regex("""https?://[^\s"'<>]+""")

    fun extractFirstUrl(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed.startsWith("magnet:", ignoreCase = true)) return trimmed
        return urlRegex.find(trimmed)?.value?.trimEnd('.', ',', ';', ')', ']') ?: trimmed
    }

    fun isMediaUrl(rawUrl: String): Boolean {
        val clean = extractFirstUrl(rawUrl).lowercase()
        if (clean.contains(".m3u8") || clean.contains(".mpd")) return true
        val host = runCatching { android.net.Uri.parse(clean).host?.lowercase() ?: "" }.getOrDefault("")
        if (host.isBlank()) return false
        return mediaHosts.any { host == it || host.endsWith(".$it") }
    }

    fun initAsync(context: Context) {
        if (initStarted) return
        initStarted = true
        val appCtx = context.applicationContext
        _state.update { it.copy(initializing = true, error = null) }
        scope.launch {
            runCatching {
                YoutubeDL.getInstance().init(appCtx)
                FFmpeg.getInstance().init(appCtx)
                val ver = runCatching { YoutubeDL.getInstance().version(appCtx) }.getOrNull()
                _state.update {
                    it.copy(
                        initializing = false,
                        ready = true,
                        version = ver ?: "embutido",
                        error = null,
                    )
                }
            }.onFailure { err ->
                Log.e(TAG, "Failed to init YoutubeDL/FFmpeg", err)
                _state.update {
                    it.copy(
                        initializing = false,
                        ready = false,
                        error = err.message ?: "Falha ao inicializar yt-dlp/FFmpeg",
                    )
                }
            }
        }
    }

    fun updateYtDlp(context: Context) {
        val appCtx = context.applicationContext
        if (_state.value.updating) return
        _state.update { it.copy(updating = true, lastUpdateMessage = "Verificando atualizações...") }
        scope.launch {
            runCatching {
                if (!_state.value.ready) {
                    YoutubeDL.getInstance().init(appCtx)
                    FFmpeg.getInstance().init(appCtx)
                }
                val status = YoutubeDL.getInstance().updateYoutubeDL(appCtx, YoutubeDL.UpdateChannel.STABLE)
                val ver = runCatching { YoutubeDL.getInstance().version(appCtx) }.getOrNull()
                val msg = when (status) {
                    YoutubeDL.UpdateStatus.DONE -> "yt-dlp atualizado (${ver ?: "ok"})"
                    YoutubeDL.UpdateStatus.ALREADY_UP_TO_DATE -> "yt-dlp já está atualizado (${ver ?: "ok"})"
                    else -> "Status: $status"
                }
                _state.update {
                    it.copy(
                        ready = true,
                        updating = false,
                        version = ver ?: it.version,
                        lastUpdateMessage = msg,
                        error = null,
                    )
                }
            }.onFailure { err ->
                _state.update {
                    it.copy(
                        updating = false,
                        lastUpdateMessage = "Erro ao atualizar: ${err.message}",
                    )
                }
            }
        }
    }

    fun activeCount(): Int = _items.value.count { it.isActive }

    fun totalSpeedBps(): Long = _items.value.filter { it.isActive }.sumOf { it.speedBps }

    fun startMediaDownload(
        context: Context,
        rawUrl: String,
        saveDir: String,
        filenameHint: String? = null,
        quality: MediaQuality = MediaQuality.BEST,
        replaceExisting: Boolean = false,
    ): String {
        val appCtx = context.applicationContext
        val cleanUrl = extractFirstUrl(rawUrl)
        val id = "media-${UUID.randomUUID()}"
        val outDir = File(saveDir).apply { mkdirs() }
        val displayName = filenameHint?.takeIf { it.isNotBlank() } ?: cleanUrl.substringAfterLast('/').substringBefore('?').ifBlank { "Vídeo" }

        val initial = MediaDownloadItem(
            id = id,
            url = cleanUrl,
            filename = displayName,
            saveDir = outDir.absolutePath,
            status = "downloading",
            statusLabel = "Preparando yt-dlp...",
        )
        _items.update { listOf(initial) + it }

        scope.launch {
            runCatching {
                if (!_state.value.ready) {
                    YoutubeDL.getInstance().init(appCtx)
                    FFmpeg.getInstance().init(appCtx)
                    val ver = runCatching { YoutubeDL.getInstance().version(appCtx) }.getOrNull()
                    _state.update { it.copy(ready = true, initializing = false, version = ver ?: "embutido") }
                }

                val safeHint = filenameHint?.trim()
                    ?.replace(Regex("""[\\/:*?"<>|]"""), "_")
                    ?.takeIf { it.isNotEmpty() }

                val outputTemplate = if (safeHint != null) {
                    "${outDir.absolutePath}/$safeHint.%(ext)s"
                } else {
                    "${outDir.absolutePath}/%(title).100s [%(id)s].%(ext)s"
                }

                val request = YoutubeDLRequest(cleanUrl).apply {
                    if (quality.audioOnly) {
                        addOption("-f", quality.formatSpec)
                        addOption("-x")
                        addOption("--audio-format", "mp3")
                    } else {
                        addOption("-f", quality.formatSpec)
                        addOption("--merge-output-format", "mp4")
                    }
                    if (replaceExisting) {
                        addOption("--force-overwrites")
                    }
                    addOption("--no-playlist")
                    addOption("--newline")
                    addOption("-o", outputTemplate)
                }

                var detectedPath = ""
                var lastLabel = "Baixando mídia..."

                YoutubeDL.getInstance().execute(request, id) { progress, etaInSeconds, line ->
                    val trimmedLine = line.orEmpty().trim()
                    if (trimmedLine.contains("Destination:")) {
                        val path = trimmedLine.substringAfter("Destination:").trim()
                        if (path.isNotBlank()) detectedPath = path
                    } else if (trimmedLine.contains("Merging formats into")) {
                        val path = trimmedLine.substringAfter("Merging formats into").trim().trim('"')
                        if (path.isNotBlank()) detectedPath = path
                        lastLabel = "Mesclando vídeo e áudio..."
                    } else if (trimmedLine.contains("already been downloaded")) {
                        val path = trimmedLine.substringAfter("[download]").substringBefore("has already been downloaded").trim()
                        if (path.isNotBlank()) detectedPath = path
                    } else if (trimmedLine.startsWith("[download]") && trimmedLine.contains("%")) {
                        val speedStr = Regex("""at\s+([0-9.]+\s*[KMG]i?B/s)""").find(trimmedLine)?.groupValues?.get(1)
                        lastLabel = if (speedStr != null) "Baixando • $speedStr" else "Baixando..."
                    }

                    val parsedSpeed = parseSpeedToBps(trimmedLine)
                    val pct = if (progress >= 0f) (progress / 100f).coerceIn(0f, 1f) else 0f
                    val name = if (detectedPath.isNotBlank()) File(detectedPath).name else displayName

                    updateItem(id) {
                        it.copy(
                            filename = name,
                            filePath = if (detectedPath.isNotBlank()) detectedPath else it.filePath,
                            progress = pct,
                            etaSecs = if (etaInSeconds >= 0L) etaInSeconds else null,
                            speedBps = parsedSpeed ?: it.speedBps,
                            status = "downloading",
                            statusLabel = lastLabel,
                            isActive = true,
                            isFinished = false,
                        )
                    }
                }

                val finalFile = if (detectedPath.isNotBlank() && File(detectedPath).exists()) {
                    File(detectedPath)
                } else {
                    outDir.listFiles()?.maxByOrNull { it.lastModified() }
                }

                updateItem(id) {
                    it.copy(
                        filename = finalFile?.name ?: it.filename,
                        filePath = finalFile?.absolutePath ?: it.filePath,
                        progress = 1f,
                        speedBps = 0L,
                        etaSecs = null,
                        downloadedBytes = finalFile?.length() ?: it.downloadedBytes,
                        totalBytes = finalFile?.length() ?: it.totalBytes,
                        status = "completed",
                        statusLabel = "Concluído",
                        isActive = false,
                        isFinished = true,
                        error = null,
                    )
                }
            }.onFailure { err ->
                Log.e(TAG, "Media download failed for $cleanUrl", err)
                val msg = err.message?.lines()?.lastOrNull { it.isNotBlank() } ?: "Falha ao baixar mídia"
                updateItem(id) {
                    it.copy(
                        status = "failed",
                        statusLabel = "Erro",
                        error = msg,
                        speedBps = 0L,
                        etaSecs = null,
                        isActive = false,
                        isFinished = false,
                    )
                }
            }
        }
        return id
    }

    fun cancelOrRemove(id: String, deleteFile: Boolean) {
        val existing = _items.value.find { it.id == id }
        if (existing?.isActive == true) {
            runCatching { YoutubeDL.getInstance().destroyProcessById(id) }
        }
        if (deleteFile && !existing?.filePath.isNullOrBlank()) {
            runCatching { File(existing!!.filePath).delete() }
        }
        _items.update { list -> list.filterNot { it.id == id } }
    }

    fun isMediaId(id: String): Boolean = id.startsWith("media-")

    private fun updateItem(id: String, transform: (MediaDownloadItem) -> MediaDownloadItem) {
        _items.update { list -> list.map { if (it.id == id) transform(it) else it } }
    }

    private fun parseSpeedToBps(line: String): Long? {
        val m = Regex("""at\s+([0-9.]+)\s*([KMG])?i?B/s""").find(line) ?: return null
        val value = m.groupValues[1].toDoubleOrNull() ?: return null
        return when (m.groupValues[2]) {
            "G" -> (value * 1024 * 1024 * 1024).toLong()
            "M" -> (value * 1024 * 1024).toLong()
            "K" -> (value * 1024).toLong()
            else -> value.toLong()
        }
    }
}
