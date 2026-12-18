package com.igniz608.vortexdl.core

import android.content.Context
import android.util.Log
import com.yausername.ffmpeg.FFmpeg
import com.yausername.youtubedl_android.YoutubeDL
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

enum class AndroidCompressionCodec(val label: String, val ffmpegCodec: String) {
    H264("H.264 (Universal / Redes sociais)", "libx264"),
    HEVC("HEVC / H.265 (Menor tamanho)", "libx265"),
}

enum class SocialPreset(
    val key: String,
    val label: String,
    val subtitle: String,
    val maxBytes: Long? = null,
    val maxHeight: Int? = null,
    val targetVideoKbps: Int? = null,
    val audioKbps: Int = 128,
    val crfFloor: Int = 18,
    val defaultRatio: Float = 0.55f,
    val forceH264: Boolean = true,
) {
    CUSTOM(
        key = "custom",
        label = "Manual",
        subtitle = "Ajuste livre pelo slider abaixo",
        maxBytes = null,
        maxHeight = null,
        targetVideoKbps = null,
        audioKbps = 128,
        crfFloor = 18,
        defaultRatio = 0.55f,
        forceH264 = false,
    ),
    WHATSAPP(
        key = "whatsapp",
        label = "WhatsApp",
        subtitle = "Máx. 15 MB • 720p H.264 (evita recompressão)",
        maxBytes = 15L * 1024L * 1024L,
        maxHeight = 720,
        targetVideoKbps = null,
        audioKbps = 128,
        crfFloor = 19,
        defaultRatio = 0.70f,
        forceH264 = true,
    ),
    INSTAGRAM(
        key = "instagram",
        label = "Instagram",
        subtitle = "1080p • ~3,5 Mbps H.264 (Reels/Feed nítido)",
        maxBytes = null,
        maxHeight = 1080,
        targetVideoKbps = 3500,
        audioKbps = 128,
        crfFloor = 19,
        defaultRatio = 0.65f,
        forceH264 = true,
    ),
    DISCORD(
        key = "discord",
        label = "Discord (10 MB)",
        subtitle = "Máx. 9,5 MB • ideal para plano gratuito",
        maxBytes = (9.5 * 1024 * 1024).toLong(),
        maxHeight = 720,
        targetVideoKbps = null,
        audioKbps = 96,
        crfFloor = 20,
        defaultRatio = 0.50f,
        forceH264 = true,
    ),
    TIKTOK(
        key = "tiktok",
        label = "TikTok",
        subtitle = "1080p • ~6 Mbps H.264 (alta nitidez)",
        maxBytes = null,
        maxHeight = 1080,
        targetVideoKbps = 6000,
        audioKbps = 128,
        crfFloor = 18,
        defaultRatio = 0.75f,
        forceH264 = true,
    ),
}

data class CompressionPlan(
    val preset: SocialPreset,
    val targetRatio: Float, // 0.15 .. 0.95 (used when preset == CUSTOM)
    val codec: AndroidCompressionCodec,
    val estimatedBytes: Long,
    val targetVideoKbps: Int?,
    val crf: Int,
)

object VideoCompressor {
    private const val TAG = "VideoCompressor"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val activeProcesses = ConcurrentHashMap<String, Process>()

    private val videoExtensions = setOf("mp4", "mkv", "mov", "webm", "avi", "m4v", "flv", "ts", "3gp", "wmv")

    private val _jobs = MutableStateFlow<List<MediaDownloadItem>>(emptyList())
    val jobs: StateFlow<List<MediaDownloadItem>> = _jobs.asStateFlow()

    fun isVideoFile(file: File): Boolean = file.exists() && file.extension.lowercase() in videoExtensions

    fun isCompressId(id: String): Boolean = id.startsWith("compress-")

    fun activeCount(): Int = _jobs.value.count { it.isActive }

    fun estimatePlan(
        originalBytes: Long,
        durationSecs: Double?,
        preset: SocialPreset,
        sliderRatio: Float,
        selectedCodec: AndroidCompressionCodec,
    ): CompressionPlan {
        val codec = if (preset.forceH264) AndroidCompressionCodec.H264 else selectedCodec
        val ratio = sliderRatio.coerceIn(0.15f, 0.95f)
        val dur = durationSecs?.takeIf { it > 0.5 }

        // If preset has a hard max byte cap (WhatsApp 15MB, Discord 9.5MB)
        preset.maxBytes?.let { cap ->
            val targetBytes = minOf(cap, originalBytes)
            val videoKbps = dur?.let {
                val totalKbps = ((targetBytes * 8.0) / it) / 1000.0
                (totalKbps - preset.audioKbps).toInt().coerceIn(250, 8000)
            }
            return CompressionPlan(
                preset = preset,
                targetRatio = (targetBytes.toFloat() / maxOf(originalBytes, 1L).toFloat()).coerceIn(0.1f, 1f),
                codec = codec,
                estimatedBytes = targetBytes,
                targetVideoKbps = videoKbps,
                crf = preset.crfFloor,
            )
        }

        // If preset has a fixed sweet-spot bitrate (Instagram, TikTok)
        preset.targetVideoKbps?.let { kbps ->
            val estBytes = dur?.let {
                val totalBits = (kbps + preset.audioKbps).toDouble() * 1000.0 * it
                minOf((totalBits / 8.0).toLong(), (originalBytes * 0.95).toLong())
            } ?: (originalBytes * preset.defaultRatio).toLong()
            return CompressionPlan(
                preset = preset,
                targetRatio = (estBytes.toFloat() / maxOf(originalBytes, 1L).toFloat()).coerceIn(0.15f, 0.95f),
                codec = codec,
                estimatedBytes = estBytes,
                targetVideoKbps = kbps,
                crf = preset.crfFloor,
            )
        }

        // Custom slider mode (visually lossless at high ratio -> aggressive at low ratio)
        val targetBytes = (originalBytes * ratio).toLong().coerceAtLeast(100_000L)
        val videoKbps = dur?.let {
            val totalKbps = ((targetBytes * 8.0) / it) / 1000.0
            (totalKbps - preset.audioKbps).toInt().coerceIn(200, 16_000)
        }
        val crf = when {
            codec == AndroidCompressionCodec.HEVC -> ((1f - ratio) * 18f + 19f).toInt().coerceIn(19, 36)
            else -> ((1f - ratio) * 17f + 17f).toInt().coerceIn(17, 34)
        }
        return CompressionPlan(
            preset = preset,
            targetRatio = ratio,
            codec = codec,
            estimatedBytes = targetBytes,
            targetVideoKbps = videoKbps,
            crf = crf,
        )
    }

    suspend fun probeDurationSecs(context: Context, file: File): Double? = withContext(Dispatchers.IO) {
        runCatching {
            runCatching { YoutubeDL.getInstance().init(context.applicationContext) }
            runCatching { FFmpeg.getInstance().init(context.applicationContext) }
            val ffprobe = resolveBinary(context.applicationContext, "libffprobe.so", "ffprobe") ?: return@runCatching null
            val pb = ProcessBuilder(
                ffprobe.absolutePath,
                "-v", "error",
                "-show_entries", "format=duration",
                "-of", "default=noprint_wrappers=1:nokey=1",
                file.absolutePath,
            ).redirectErrorStream(true)
            configureEnv(pb, context.applicationContext)
            val proc = pb.start()
            val out = proc.inputStream.bufferedReader().use { it.readText().trim() }
            proc.waitFor()
            out.lines().firstOrNull()?.trim()?.toDoubleOrNull()?.takeIf { it > 0.0 }
        }.getOrNull()
    }

    fun compressVideos(
        context: Context,
        files: List<File>,
        preset: SocialPreset,
        sliderRatio: Float,
        codec: AndroidCompressionCodec,
    ) {
        val appCtx = context.applicationContext
        files.filter(::isVideoFile).forEach { inputFile ->
            startJob(appCtx, inputFile, preset, sliderRatio, codec)
        }
    }

    private fun startJob(
        context: Context,
        inputFile: File,
        preset: SocialPreset,
        sliderRatio: Float,
        codec: AndroidCompressionCodec,
    ) {
        val id = "compress-${UUID.randomUUID()}"
        val outDir = inputFile.parentFile ?: File(context.filesDir, "vortex")
        val suffix = if (preset == SocialPreset.CUSTOM) {
            "C${(sliderRatio * 100).toInt()}"
        } else {
            preset.key
        }
        val outName = uniqueOutputName(outDir, "${inputFile.nameWithoutExtension}_$suffix.mp4")
        val outputFile = File(outDir, outName)

        val initial = MediaDownloadItem(
            id = id,
            url = inputFile.absolutePath,
            filename = outName,
            saveDir = outDir.absolutePath,
            filePath = outputFile.absolutePath,
            progress = 0f,
            status = "downloading",
            statusLabel = "Preparando FFmpeg...",
            totalBytes = inputFile.length(),
            downloadedBytes = 0L,
            isActive = true,
            isFinished = false,
        )
        _jobs.update { listOf(initial) + it }

        scope.launch {
            runCatching {
                runCatching { YoutubeDL.getInstance().init(context) }
                runCatching { FFmpeg.getInstance().init(context) }

                val ffmpegBin = resolveBinary(context, "libffmpeg.so", "ffmpeg")
                    ?: error("FFmpeg embutido não encontrado.")

                val durationSecs = probeDurationSecs(context, inputFile)
                val plan = estimatePlan(inputFile.length(), durationSecs, preset, sliderRatio, codec)

                // Build safe video filter (guarantees even dimensions so libx264/libx265 never fail)
                val vf = if (preset.maxHeight != null) {
                    "scale='if(gt(ih,${preset.maxHeight}),trunc(iw*${preset.maxHeight}/ih/2)*2,trunc(iw/2)*2)':'if(gt(ih,${preset.maxHeight}),${preset.maxHeight},trunc(ih/2)*2)'"
                } else {
                    "scale=trunc(iw/2)*2:trunc(ih/2)*2"
                }

                val cmd = buildList {
                    add(ffmpegBin.absolutePath)
                    add("-nostdin")
                    add("-y")
                    add("-i")
                    add(inputFile.absolutePath)
                    add("-vf")
                    add(vf)
                    add("-c:v")
                    add(plan.codec.ffmpegCodec)
                    add("-preset")
                    add("veryfast")
                    if (plan.targetVideoKbps != null && (preset.maxBytes != null || preset.targetVideoKbps != null || sliderRatio < 0.90f)) {
                        add("-crf")
                        add(plan.crf.toString())
                        add("-maxrate")
                        add("${plan.targetVideoKbps}k")
                        add("-bufsize")
                        add("${plan.targetVideoKbps * 2}k")
                    } else {
                        add("-crf")
                        add(plan.crf.toString())
                    }
                    add("-pix_fmt")
                    add("yuv420p")
                    add("-c:a")
                    add("aac")
                    add("-b:a")
                    add("${preset.audioKbps}k")
                    add("-movflags")
                    add("+faststart")
                    add(outputFile.absolutePath)
                }

                val pb = ProcessBuilder(cmd).redirectErrorStream(true)
                configureEnv(pb, context)

                val process = pb.start()
                activeProcesses[id] = process

                var totalDuration = durationSecs
                val durationRegex = Regex("""Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)""")
                val timeRegex = Regex("""time=\s*(\d+):(\d+):(\d+(?:\.\d+)?)""")
                val tailLines = ArrayDeque<String>()

                BufferedReader(InputStreamReader(process.inputStream)).use { reader ->
                    var line: String?
                    while (reader.readLine().also { line = it } != null) {
                        val txt = line.orEmpty().trim()
                        if (txt.isNotEmpty()) {
                            tailLines.addLast(txt)
                            if (tailLines.size > 8) tailLines.removeFirst()
                        }
                        if (totalDuration == null) {
                            durationRegex.find(txt)?.let { m ->
                                totalDuration = toSeconds(m.groupValues[1], m.groupValues[2], m.groupValues[3])
                            }
                        }
                        val dur = totalDuration
                        if (dur != null && dur > 0.0) {
                            timeRegex.find(txt)?.let { m ->
                                val cur = toSeconds(m.groupValues[1], m.groupValues[2], m.groupValues[3])
                                val pct = (cur / dur).toFloat().coerceIn(0f, 0.99f)
                                val pctText = (pct * 100).toInt()
                                updateJob(id) {
                                    it.copy(
                                        progress = pct,
                                        statusLabel = "Comprimindo (${preset.label}) • $pctText%",
                                        downloadedBytes = if (outputFile.exists()) outputFile.length() else it.downloadedBytes,
                                    )
                                }
                            }
                        }
                    }
                }

                val exitCode = process.waitFor()
                activeProcesses.remove(id)
                if (exitCode != 0 || !outputFile.exists() || outputFile.length() == 0L) {
                    val reason = tailLines.lastOrNull {
                        it.contains("error", ignoreCase = true) ||
                            it.contains("cannot", ignoreCase = true) ||
                            it.contains("not found", ignoreCase = true) ||
                            it.contains("failed", ignoreCase = true) ||
                            it.contains("invalid", ignoreCase = true)
                    } ?: tailLines.lastOrNull() ?: "código $exitCode"
                    error("FFmpeg ($exitCode): $reason")
                }

                val origSize = inputFile.length()
                val newSize = outputFile.length()
                val savedPct = if (origSize > 0L) (((origSize - newSize).toDouble() / origSize.toDouble()) * 100.0).toInt() else 0
                val summaryLabel = if (savedPct >= 0) {
                    "Concluído (-$savedPct% • ${formatBytes(newSize)})"
                } else {
                    "Concluído (${formatBytes(newSize)})"
                }

                updateJob(id) {
                    it.copy(
                        progress = 1f,
                        downloadedBytes = newSize,
                        totalBytes = newSize,
                        status = "completed",
                        statusLabel = summaryLabel,
                        isActive = false,
                        isFinished = true,
                        error = null,
                    )
                }
            }.onFailure { err ->
                activeProcesses.remove(id)
                Log.e(TAG, "Compression failed for ${inputFile.name}", err)
                updateJob(id) {
                    it.copy(
                        status = "failed",
                        statusLabel = "Erro",
                        error = err.message ?: "Falha na compressão",
                        isActive = false,
                        isFinished = false,
                    )
                }
            }
        }
    }

    fun cancelOrRemove(id: String, deleteFile: Boolean) {
        activeProcesses.remove(id)?.destroyForcibly()
        val existing = _jobs.value.find { it.id == id }
        if (deleteFile && !existing?.filePath.isNullOrBlank()) {
            runCatching { File(existing!!.filePath).delete() }
        }
        _jobs.update { list -> list.filterNot { it.id == id } }
    }

    private fun configureEnv(pb: ProcessBuilder, context: Context) {
        val env = pb.environment()
        val libDirs = buildSet {
            add(context.applicationInfo.nativeLibraryDir)
            listOf(context.noBackupFilesDir, context.filesDir).forEach { root ->
                val pkgs = File(root, "youtubedl-android/packages")
                if (pkgs.isDirectory) {
                    pkgs.listFiles()?.forEach { pkg ->
                        val usrLib = File(pkg, "usr/lib")
                        if (usrLib.isDirectory) add(usrLib.absolutePath)
                    }
                }
            }
        }
        val existingLd = env["LD_LIBRARY_PATH"].orEmpty()
        env["LD_LIBRARY_PATH"] = (libDirs + listOfNotNull(existingLd.takeIf { it.isNotBlank() }))
            .joinToString(":")
    }

    private fun resolveBinary(context: Context, soName: String, fallbackName: String): File? {
        val candidates = listOf(
            File(context.applicationInfo.nativeLibraryDir, soName),
            File(context.noBackupFilesDir, "youtubedl-android/packages/ffmpeg/usr/bin/$fallbackName"),
            File(context.filesDir, "youtubedl-android/packages/ffmpeg/usr/bin/$fallbackName"),
        )
        return candidates.firstOrNull { it.exists() && it.canExecute() }
            ?: candidates.firstOrNull { it.exists() }
    }

    private fun toSeconds(h: String, m: String, s: String): Double {
        return (h.toDoubleOrNull() ?: 0.0) * 3600.0 +
            (m.toDoubleOrNull() ?: 0.0) * 60.0 +
            (s.toDoubleOrNull() ?: 0.0)
    }

    private fun uniqueOutputName(dir: File, baseName: String): String {
        val dot = baseName.lastIndexOf('.')
        val stem = if (dot > 0) baseName.substring(0, dot) else baseName
        val ext = if (dot > 0) baseName.substring(dot) else ""
        if (!File(dir, baseName).exists()) return baseName
        var i = 1
        while (File(dir, "$stem ($i)$ext").exists()) i++
        return "$stem ($i)$ext"
    }

    private fun updateJob(id: String, transform: (MediaDownloadItem) -> MediaDownloadItem) {
        _jobs.update { list -> list.map { if (it.id == id) transform(it) else it } }
    }
}
