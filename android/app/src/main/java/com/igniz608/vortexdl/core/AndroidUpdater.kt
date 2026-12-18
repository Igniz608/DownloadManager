package com.igniz608.vortexdl.core

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

data class UpdateState(
    val currentVersion: String = "0.1.30",
    val checking: Boolean = false,
    val downloading: Boolean = false,
    val downloadProgress: Float = 0f,
    val availableVersion: String? = null,
    val apkUrl: String? = null,
    val message: String? = null,
)

object AndroidUpdater {
    private const val RELEASES_API = "https://api.github.com/repos/Igniz608/DownloadManager/releases/latest"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val _state = MutableStateFlow(UpdateState())
    val state: StateFlow<UpdateState> = _state.asStateFlow()

    fun getCurrentVersion(context: Context): String = runCatching {
        context.packageManager.getPackageInfo(context.packageName, 0).versionName ?: "0.1.30"
    }.getOrDefault("0.1.30")

    fun checkForUpdates(context: Context, autoDownload: Boolean = false) {
        val appCtx = context.applicationContext
        val current = getCurrentVersion(appCtx)
        if (_state.value.checking || _state.value.downloading) return
        _state.update { it.copy(currentVersion = current, checking = true, message = "Verificando...") }

        scope.launch {
            runCatching {
                val conn = (URL(RELEASES_API).openConnection() as HttpURLConnection).apply {
                    connectTimeout = 10_000
                    readTimeout = 10_000
                    setRequestProperty("Accept", "application/vnd.github+json")
                    setRequestProperty("User-Agent", "VortexDL-Android/$current")
                }
                val code = conn.responseCode
                if (code !in 200..299) {
                    error("HTTP $code")
                }
                val body = conn.inputStream.bufferedReader().use { it.readText() }
                conn.disconnect()

                val json = JSONObject(body)
                val tag = json.optString("tag_name").trim().removePrefix("v").removePrefix("V")
                val assets = json.optJSONArray("assets")
                var apkUrl: String? = null
                if (assets != null) {
                    for (i in 0 until assets.length()) {
                        val a = assets.getJSONObject(i)
                        val name = a.optString("name").lowercase()
                        if (name.endsWith(".apk") && name.contains("android")) {
                            apkUrl = a.optString("browser_download_url")
                            break
                        }
                    }
                    if (apkUrl == null) {
                        for (i in 0 until assets.length()) {
                            val a = assets.getJSONObject(i)
                            if (a.optString("name").lowercase().endsWith(".apk")) {
                                apkUrl = a.optString("browser_download_url")
                                break
                            }
                        }
                    }
                }

                if (tag.isNotBlank() && compareVersions(tag, current) > 0 && !apkUrl.isNullOrBlank()) {
                    _state.update {
                        it.copy(
                            checking = false,
                            availableVersion = tag,
                            apkUrl = apkUrl,
                            message = "Nova versão v$tag disponível!"
                        )
                    }
                    if (autoDownload) {
                        downloadAndInstall(appCtx, apkUrl, tag)
                    }
                } else {
                    _state.update {
                        it.copy(
                            checking = false,
                            availableVersion = null,
                            apkUrl = null,
                            message = "Você já está na versão mais recente (v$current)."
                        )
                    }
                }
            }.onFailure { err ->
                _state.update {
                    it.copy(
                        checking = false,
                        message = "Erro ao verificar atualização: ${err.message}"
                    )
                }
            }
        }
    }

    fun downloadAndInstall(context: Context, url: String? = _state.value.apkUrl, version: String? = _state.value.availableVersion) {
        if (url.isNullOrBlank() || _state.value.downloading) return
        val appCtx = context.applicationContext
        _state.update { it.copy(downloading = true, downloadProgress = 0f, message = "Baixando atualização...") }

        scope.launch {
            runCatching {
                val updatesDir = File(appCtx.cacheDir, "updates").apply { mkdirs() }
                val outFile = File(updatesDir, "VortexDL-${version ?: "update"}.apk")
                if (outFile.exists()) outFile.delete()

                val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                    instanceFollowRedirects = true
                    connectTimeout = 15_000
                    readTimeout = 30_000
                    setRequestProperty("User-Agent", "VortexDL-Android")
                }
                val total = conn.contentLengthLong
                var downloaded = 0L
                conn.inputStream.use { input ->
                    outFile.outputStream().use { output ->
                        val buf = ByteArray(16 * 1024)
                        while (true) {
                            val read = input.read(buf)
                            if (read <= 0) break
                            output.write(buf, 0, read)
                            downloaded += read
                            if (total > 0L) {
                                _state.update {
                                    it.copy(downloadProgress = (downloaded.toFloat() / total.toFloat()).coerceIn(0f, 1f))
                                }
                            }
                        }
                    }
                }
                conn.disconnect()

                _state.update {
                    it.copy(downloading = false, downloadProgress = 1f, message = "Abrindo instalador...")
                }

                installApk(appCtx, outFile)
            }.onFailure { err ->
                _state.update {
                    it.copy(downloading = false, message = "Falha no download da atualização: ${err.message}")
                }
            }
        }
    }

    private fun installApk(context: Context, apkFile: File) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !context.packageManager.canRequestPackageInstalls()) {
            val permIntent = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${context.packageName}")
            ).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(permIntent)
            return
        }
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apkFile)
        val intent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(intent)
    }

    private fun compareVersions(a: String, b: String): Int {
        val pa = a.split(".").map { it.takeWhile(Char::isDigit).toIntOrNull() ?: 0 }
        val pb = b.split(".").map { it.takeWhile(Char::isDigit).toIntOrNull() ?: 0 }
        val maxLen = maxOf(pa.size, pb.size)
        for (i in 0 until maxLen) {
            val va = pa.getOrElse(i) { 0 }
            val vb = pb.getOrElse(i) { 0 }
            if (va != vb) return va.compareTo(vb)
        }
        return 0
    }
}
