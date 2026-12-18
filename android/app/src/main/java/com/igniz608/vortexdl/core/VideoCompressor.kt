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
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

enum class AndroidCompressionLevel(
    val number: Int,
    val labelPt: String,
    val descPt: String,
    val crfH264: Int,
    val crfHevc: Int,
    val preset: String,
) {
    LEVEL_1_LOW(1, "1 · Leve", "Menor redução (~25%), qualidade quase idêntica.", 20, 23, "faster"),
    LEVEL_2_BALANCED(2, "2 · Equilibrado", "Redução equilibrada (~45%), ótima nitidez.", 23, 26, "faster"),
    LEVEL_3_MEDIUM(3, "3 · Médio", "Redução forte (~60%), boa qualidade geral.", 26, 29, "fast"),
    LEVEL_4_HIGH(4, "4 · Alto", "Alta compressão (~75%), ideal para compartilhar.", 29, 32, "fast"),
    LEVEL_5_MAX(5, "5 · Máximo", "Menor tamanho (~85%), máxima eficiência.", 33, 36, "medium"),
}

enum class AndroidCompressionCodec(val label: String, val ffmpegCodec: String) {
    H264("H.264 (Compatibilidade universal)", "libx264"),
    HEVC("HEVC / H.265 (Menor tamanho)", "libx265"),
}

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

    fun compressVideos(
        context: Context,
        files: List<File>,
        level: AndroidCompressionLevel,
        codec: AndroidCompressionCodec,
    ) {
        val appCtx = context.applicationContext
        files.filter(::isVideoFile).forEach { inputFile ->
            startJob(appCtx, inputFile, level, codec)
        }
    }

    private fun startJob(
        context: Context,
        inputFile: File,
        level: AndroidCompressionLevel,
        codec: AndroidCompressionCodec,
    ) {
        val id = "compress-${UUID.randomUUID()}"
        val outDir = inputFile.parentFile ?: File(context.filesDir, "vortex")
        val outName = uniqueOutputName(outDir, "${inputFile.nameWithoutExtension}_L${level.number}.mp4")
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

                val ffmpegBin = resolveFfmpegBinary(context)
                    ?: error("FFmpeg embutido não encontrado.")

                val crf = if (codec == AndroidCompressionCodec.HEVC) level.crfHevc else level.crfH264
                val cmd = listOf(
                    ffmpegBin.absolutePath,
                    "-y",
                    "-i", inputFile.absolutePath,
                    "-c:v", codec.ffmpegCodec,
                    "-crf", crf.toString(),
                    "-preset", level.preset,
                    "-pix_fmt", "yuv420p",
                    "-c:a", "aac",
                    "-b:a", "128k",
                    "-movflags", "+faststart",
                    outputFile.absolutePath,
                )

                val pb = ProcessBuilder(cmd).redirectErrorStream(true)
                val env = pb.environment()
                val libDirs = buildList {
                    add(context.applicationInfo.nativeLibraryDir)
                    val pkgLib = File(context.noBackupFilesDir, "youtubedl-android/packages/ffmpeg/usr/lib")
                    if (pkgLib.exists()) add(pkgLib.absolutePath)
                }
                val existingLd = env["LD_LIBRARY_PATH"].orEmpty()
                env["LD_LIBRARY_PATH"] = (libDirs + listOfNotNull(existingLd.takeIf { it.isNotBlank() }))
                    .joinToString(":")

                val process = pb.start()
                activeProcesses[id] = process

                var totalDurationSecs: Double? = null
                val durationRegex = Regex("""Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)""")
                val timeRegex = Regex("""time=\s*(\d+):(\d+):(\d+(?:\.\d+)?)""")

                BufferedReader(InputStreamReader(process.inputStream)).use { reader ->
                    var line: String?
                    while (reader.readLine().also { line = it } != null) {
                        val txt = line.orEmpty()
                        if (totalDurationSecs == null) {
                            durationRegex.find(txt)?.let { m ->
                                totalDurationSecs = toSeconds(m.groupValues[1], m.groupValues[2], m.groupValues[3])
                            }
                        }
                        val dur = totalDurationSecs
                        if (dur != null && dur > 0.0) {
                            timeRegex.find(txt)?.let { m ->
                                val cur = toSeconds(m.groupValues[1], m.groupValues[2], m.groupValues[3])
                                val pct = (cur / dur).toFloat().coerceIn(0f, 0.99f)
                                val pctText = (pct * 100).toInt()
                                updateJob(id) {
                                    it.copy(
                                        progress = pct,
                                        statusLabel = "Comprimindo (${level.number}/5) • $pctText%",
                                        downloadedBytes = if (outputFile.exists()) outputFile.length() else it.downloadedBytes,
                                    )
                                }
                            }
                        }
                    }
                }

                val exitCode = process.waitFor()
                activeProcesses.remove(id)
                if (exitCode != 0 || !outputFile.exists()) {
                    error("FFmpeg finalizou com código $exitCode")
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

    private fun resolveFfmpegBinary(context: Context): File? {
        val candidates = listOf(
            File(context.applicationInfo.nativeLibraryDir, "libffmpeg.so"),
            File(context.noBackupFilesDir, "youtubedl-android/packages/ffmpeg/usr/bin/ffmpeg"),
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
