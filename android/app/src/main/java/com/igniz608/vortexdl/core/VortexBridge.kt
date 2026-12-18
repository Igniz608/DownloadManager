package com.igniz608.vortexdl.core

import android.content.Context
import org.json.JSONObject

data class DownloadDto(
    val id: String,
    val filename: String,
    val url: String,
    val kind: String,
    val status: String,
    val statusLabel: String,
    val error: String?,
    val totalBytes: Long?,
    val downloadedBytes: Long,
    val speedBps: Long,
    val etaSecs: Long?,
    val saveDir: String,
    val filePath: String,
    val priority: Int,
    val connections: Int,
    val isActive: Boolean,
    val isFinished: Boolean,
    val overrideProgress: Float? = null,
) {
    val progress: Float
        get() {
            overrideProgress?.let { return it.coerceIn(0f, 1f) }
            val total = totalBytes ?: return if (isFinished) 1f else 0f
            return if (total > 0L) (downloadedBytes.toDouble() / total.toDouble()).toFloat().coerceIn(0f, 1f) else 0f
        }
}

data class GrabbedDto(
    val id: String,
    val url: String,
    val filename: String,
    val totalBytes: Long?,
    val category: String,
    val selected: Boolean,
    val probing: Boolean,
)

data class NoticeDto(
    val id: String,
    val message: String,
)

data class SnapshotDto(
    val downloads: List<DownloadDto> = emptyList(),
    val grabbedLinks: List<GrabbedDto> = emptyList(),
    val grabberProbing: Boolean = false,
    val totalDownloadBps: Long = 0L,
    val totalUploadBps: Long = 0L,
    val activeCount: Int = 0,
    val notifications: List<NoticeDto> = emptyList(),
)

data class SettingsDto(
    val defaultDownloadDir: String = "",
    val maxConcurrentDownloads: Int = 4,
    val defaultConnections: Int = 8,
    val speedLimitKbps: Long = 0L,
    val autoExtractArchives: Boolean = true,
    val language: String = "System",
)

object VortexBridge {
    init {
        System.loadLibrary("vortex_core")
    }

    external fun init(context: Context, dataDir: String, defaultDownloadDir: String): Boolean
    external fun getSnapshotJson(): String
    external fun addDownload(url: String, filename: String?, saveDir: String?, connections: Int): String
    external fun probeUrls(text: String): Boolean
    external fun toggleGrabbedSelection(id: String)
    external fun startSelectedGrabbed(): Int
    external fun clearGrabber()
    external fun pauseDownload(id: String)
    external fun resumeDownload(id: String)
    external fun pauseAll()
    external fun resumeAll()
    external fun removeDownload(id: String, deleteFile: Boolean)
    external fun adjustPriority(id: String, delta: Int)
    external fun dismissNotice(id: String)
    external fun getSettingsJson(): String
    external fun updateSettingsJson(json: String): Boolean
    external fun persistState()

    fun fetchSnapshot(): SnapshotDto {
        val raw = getSnapshotJson()
        if (raw.isBlank() || raw == "{}") return SnapshotDto()
        return runCatching {
            val obj = JSONObject(raw)
            val dlArr = obj.optJSONArray("downloads")
            val downloads = buildList {
                if (dlArr != null) {
                    for (i in 0 until dlArr.length()) {
                        val d = dlArr.getJSONObject(i)
                        add(
                            DownloadDto(
                                id = d.optString("id"),
                                filename = d.optString("filename"),
                                url = d.optString("url"),
                                kind = d.optString("kind"),
                                status = d.optString("status"),
                                statusLabel = d.optString("statusLabel"),
                                error = if (d.isNull("error")) null else d.optString("error"),
                                totalBytes = if (d.isNull("totalBytes")) null else d.optLong("totalBytes"),
                                downloadedBytes = d.optLong("downloadedBytes"),
                                speedBps = d.optLong("speedBps"),
                                etaSecs = if (d.isNull("etaSecs")) null else d.optLong("etaSecs"),
                                saveDir = d.optString("saveDir"),
                                filePath = d.optString("filePath"),
                                priority = d.optInt("priority"),
                                connections = d.optInt("connections", 8),
                                isActive = d.optBoolean("isActive"),
                                isFinished = d.optBoolean("isFinished"),
                            )
                        )
                    }
                }
            }
            val grArr = obj.optJSONArray("grabbedLinks")
            val grabbed = buildList {
                if (grArr != null) {
                    for (i in 0 until grArr.length()) {
                        val g = grArr.getJSONObject(i)
                        add(
                            GrabbedDto(
                                id = g.optString("id"),
                                url = g.optString("url"),
                                filename = g.optString("filename"),
                                totalBytes = if (g.isNull("totalBytes")) null else g.optLong("totalBytes"),
                                category = g.optString("category"),
                                selected = g.optBoolean("selected"),
                                probing = g.optBoolean("probing"),
                            )
                        )
                    }
                }
            }
            val ntArr = obj.optJSONArray("notifications")
            val notices = buildList {
                if (ntArr != null) {
                    for (i in 0 until ntArr.length()) {
                        val n = ntArr.getJSONObject(i)
                        add(NoticeDto(id = n.optString("id"), message = n.optString("message")))
                    }
                }
            }
            SnapshotDto(
                downloads = downloads,
                grabbedLinks = grabbed,
                grabberProbing = obj.optBoolean("grabberProbing"),
                totalDownloadBps = obj.optLong("totalDownloadBps"),
                totalUploadBps = obj.optLong("totalUploadBps"),
                activeCount = obj.optInt("activeCount"),
                notifications = notices,
            )
        }.getOrDefault(SnapshotDto())
    }

    fun fetchSettings(): SettingsDto {
        val raw = getSettingsJson()
        if (raw.isBlank() || raw == "{}") return SettingsDto()
        return runCatching {
            val s = JSONObject(raw)
            SettingsDto(
                defaultDownloadDir = s.optString("defaultDownloadDir"),
                maxConcurrentDownloads = s.optInt("maxConcurrentDownloads", 4),
                defaultConnections = s.optInt("defaultConnections", 8),
                speedLimitKbps = s.optLong("speedLimitKbps", 0L),
                autoExtractArchives = s.optBoolean("autoExtractArchives", true),
                language = s.optString("language", "System"),
            )
        }.getOrDefault(SettingsDto())
    }

    fun saveSettings(dto: SettingsDto): Boolean {
        val obj = JSONObject().apply {
            put("defaultDownloadDir", dto.defaultDownloadDir)
            put("maxConcurrentDownloads", dto.maxConcurrentDownloads)
            put("defaultConnections", dto.defaultConnections)
            put("speedLimitKbps", dto.speedLimitKbps)
            put("autoExtractArchives", dto.autoExtractArchives)
            put("language", dto.language)
        }
        return updateSettingsJson(obj.toString())
    }
}

fun formatBytes(bytes: Long): String {
    if (bytes < 1024L) return "$bytes B"
    val kb = bytes / 1024.0
    if (kb < 1024.0) return String.format("%.1f KB", kb)
    val mb = kb / 1024.0
    if (mb < 1024.0) return String.format("%.2f MB", mb)
    val gb = mb / 1024.0
    return String.format("%.2f GB", gb)
}

fun formatSpeed(bps: Long): String = "${formatBytes(bps)}/s"
