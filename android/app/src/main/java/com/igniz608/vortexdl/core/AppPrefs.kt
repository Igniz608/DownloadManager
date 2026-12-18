package com.igniz608.vortexdl.core

import android.content.Context
import java.util.Locale

enum class MediaQuality(val key: String, val labelPt: String, val labelEn: String, val labelEs: String, val formatSpec: String, val audioOnly: Boolean = false) {
    BEST("best", "Melhor (Auto)", "Best (Auto)", "Mejor (Auto)", "bv*+ba/b"),
    P1080("1080p", "1080p (Full HD)", "1080p (Full HD)", "1080p (Full HD)", "bv*[height<=1080]+ba/b[height<=1080]/b"),
    P720("720p", "720p (HD)", "720p (HD)", "720p (HD)", "bv*[height<=720]+ba/b[height<=720]/b"),
    P480("480p", "480p", "480p", "480p", "bv*[height<=480]+ba/b[height<=480]/b"),
    AUDIO("audio", "Áudio (MP3)", "Audio (MP3)", "Audio (MP3)", "ba/b", audioOnly = true);

    fun label(lang: String): String = when (lang) {
        "en" -> labelEn
        "es" -> labelEs
        else -> labelPt
    }

    companion object {
        fun fromKey(key: String?): MediaQuality = entries.firstOrNull { it.key == key } ?: BEST
    }
}

enum class AppLang(val code: String, val label: String) {
    SYSTEM("system", "Sistema"),
    PT("pt", "Português"),
    EN("en", "English"),
    ES("es", "Español");

    fun resolve(): String = when (this) {
        SYSTEM -> when (Locale.getDefault().language.lowercase()) {
            "en" -> "en"
            "es" -> "es"
            else -> "pt"
        }
        else -> code
    }

    companion object {
        fun fromCode(code: String?): AppLang = entries.firstOrNull { it.code == code } ?: SYSTEM
    }
}

class AppStrings(val lang: String) {
    private fun t(pt: String, en: String, es: String): String = when (lang) {
        "en" -> en
        "es" -> es
        else -> pt
    }

    val downloads get() = t("Downloads", "Downloads", "Descargas")
    val grabber get() = "Grabber"
    val settings get() = t("Ajustes", "Settings", "Ajustes")
    val active get() = t("ativo(s)", "active", "activo(s)")
    val emptyQueue get() = t(
        "Nenhum download na fila.\nToque em + ou compartilhe um link para baixar.",
        "No downloads in queue.\nTap + or share a link to download.",
        "No hay descargas en cola.\nToca + o comparte un enlace para descargar."
    )
    val newDownload get() = t("Novo Download", "New Download", "Nueva Descarga")
    val urlOrMagnet get() = t("URL ou Magnet", "URL or Magnet", "URL o Magnet")
    val filenameOptional get() = t("Nome do arquivo (opcional)", "File name (optional)", "Nombre del archivo (opcional)")
    val connections get() = t("Conexões", "Connections", "Conexiones")
    val quality get() = t("Qualidade", "Quality", "Calidad")
    val rememberQuality get() = t(
        "Usar como padrão e não perguntar mais",
        "Set as default and don't ask again",
        "Usar por defecto y no preguntar más"
    )
    val download get() = t("Baixar", "Download", "Descargar")
    val cancel get() = t("Cancelar", "Cancel", "Cancelar")
    val open get() = t("Abrir", "Open", "Abrir")
    val delete get() = t("Excluir", "Delete", "Eliminar")
    val removeDownload get() = t("Remover download", "Remove download", "Eliminar descarga")
    val deleteFromDisk get() = t("Excluir arquivo também do armazenamento", "Also delete file from storage", "Eliminar también el archivo")
    val saveSettings get() = t("Salvar configurações", "Save settings", "Guardar ajustes")
    val saved get() = t("Configurações salvas!", "Settings saved!", "¡Ajustes guardados!")
    val defaultFolder get() = t("Pasta padrão de downloads", "Default download folder", "Carpeta de descargas")
    val browse get() = t("Buscar", "Browse", "Elegir")
    val language get() = t("Idioma", "Language", "Idioma")
    val maxConcurrent get() = t("Downloads simultâneos", "Concurrent downloads", "Descargas simultáneas")
    val connsPerFile get() = t("Conexões por arquivo", "Connections per file", "Conexiones por archivo")
    val speedLimit get() = t("Limite global (KB/s, 0 = ilimitado)", "Global limit (KB/s, 0 = unlimited)", "Límite global (KB/s, 0 = ilimitado)")
    val mediaEngine get() = t("Motor de Mídia (yt-dlp + FFmpeg)", "Media Engine (yt-dlp + FFmpeg)", "Motor de Medios (yt-dlp + FFmpeg)")
    val updateYtDlp get() = t("Atualizar yt-dlp", "Update yt-dlp", "Actualizar yt-dlp")
    val updaterTitle get() = t("Atualizações do VortexDL", "VortexDL Updates", "Actualizaciones de VortexDL")
    val autoUpdate get() = t("Auto-atualizar quando disponível", "Auto-update when available", "Auto-actualizar cuando esté disponible")
    val checkUpdate get() = t("Verificar atualização", "Check for updates", "Buscar actualizaciones")
    val installUpdate get() = t("Instalar atualização", "Install update", "Instalar actualización")
    val duplicateTitle get() = t("Arquivo já existe", "File already exists", "El archivo ya existe")
    val duplicateDesc get() = t("Já existe um arquivo com esse nome. Deseja baixar renomeado ou substituir?", "A file with this name already exists. Rename or replace?", "Ya existe un archivo con ese nombre. ¿Renombrar o reemplazar?")
    val rename get() = t("Renomear", "Rename", "Renombrar")
    val replace get() = t("Substituir", "Replace", "Reemplazar")
    val share get() = t("Compartilhar", "Share", "Compartir")
    val compress get() = t("Comprimir (ZIP)", "Compress (ZIP)", "Comprimir (ZIP)")
    val selectAll get() = t("Todos", "All", "Todos")
    val selected get() = t("selecionado(s)", "selected", "seleccionado(s)")
    val askQualityEveryTime get() = t("Perguntar qualidade ao compartilhar", "Ask quality when sharing", "Preguntar calidad al compartir")
}

object AppPrefs {
    private const val PREFS = "vortexdl_prefs"
    private const val KEY_LANG = "lang"
    private const val KEY_AUTO_UPDATE = "auto_update"
    private const val KEY_DEFAULT_QUALITY = "default_quality"
    private const val KEY_ALWAYS_ASK_QUALITY = "always_ask_quality"

    private fun prefs(ctx: Context) = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    fun getLang(ctx: Context): AppLang = AppLang.fromCode(prefs(ctx).getString(KEY_LANG, AppLang.SYSTEM.code))
    fun setLang(ctx: Context, lang: AppLang) {
        prefs(ctx).edit().putString(KEY_LANG, lang.code).apply()
    }

    fun getAutoUpdate(ctx: Context): Boolean = prefs(ctx).getBoolean(KEY_AUTO_UPDATE, false)
    fun setAutoUpdate(ctx: Context, enabled: Boolean) {
        prefs(ctx).edit().putBoolean(KEY_AUTO_UPDATE, enabled).apply()
    }

    fun getDefaultQuality(ctx: Context): MediaQuality =
        MediaQuality.fromKey(prefs(ctx).getString(KEY_DEFAULT_QUALITY, MediaQuality.BEST.key))
    fun setDefaultQuality(ctx: Context, quality: MediaQuality) {
        prefs(ctx).edit().putString(KEY_DEFAULT_QUALITY, quality.key).apply()
    }

    fun getAlwaysAskQuality(ctx: Context): Boolean = prefs(ctx).getBoolean(KEY_ALWAYS_ASK_QUALITY, true)
    fun setAlwaysAskQuality(ctx: Context, ask: Boolean) {
        prefs(ctx).edit().putBoolean(KEY_ALWAYS_ASK_QUALITY, ask).apply()
    }
}
