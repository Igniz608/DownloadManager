package com.igniz608.vortexdl.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import com.igniz608.vortexdl.MainActivity
import com.igniz608.vortexdl.core.AndroidMediaEngine
import com.igniz608.vortexdl.core.VideoCompressor
import com.igniz608.vortexdl.core.VortexBridge
import com.igniz608.vortexdl.core.formatSpeed
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

class DownloadForegroundService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var monitorJob: Job? = null

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startForeground(NOTIFICATION_ID, buildNotification(0, 0L))
        if (monitorJob?.isActive != true) {
            monitorJob = scope.launch {
                var idleTicks = 0
                while (isActive) {
                    val snap = VortexBridge.fetchSnapshot()
                    val totalActive = snap.activeCount + AndroidMediaEngine.activeCount() + VideoCompressor.activeCount()
                    val totalSpeed = snap.totalDownloadBps + AndroidMediaEngine.totalSpeedBps()
                    if (totalActive > 0) {
                        idleTicks = 0
                        val mgr = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
                        mgr.notify(
                            NOTIFICATION_ID,
                            buildNotification(totalActive, totalSpeed)
                        )
                    } else {
                        idleTicks++
                        if (idleTicks >= 6) {
                            VortexBridge.persistState()
                            stopSelf()
                            break
                        }
                    }
                    delay(1000L)
                }
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Downloads ativos",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Mantém os downloads do VortexDL ativos em segundo plano"
                setShowBadge(false)
            }
            val mgr = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            mgr.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(activeCount: Int, speedBps: Long): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pending = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val title = if (activeCount > 0) {
            "VortexDL • $activeCount download(s) ativo(s)"
        } else {
            "VortexDL • Pronto para baixar"
        }
        val text = if (activeCount > 0) {
            "Velocidade: ${formatSpeed(speedBps)}"
        } else {
            "Motor em execução"
        }

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle(title)
            .setContentText(text)
            .setOngoing(activeCount > 0)
            .setOnlyAlertOnce(true)
            .setContentIntent(pending)
            .build()
    }

    companion object {
        private const val CHANNEL_ID = "vortexdl_downloads"
        private const val NOTIFICATION_ID = 1001

        fun ensureStarted(context: Context) {
            val intent = Intent(context, DownloadForegroundService::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
        }
    }
}
