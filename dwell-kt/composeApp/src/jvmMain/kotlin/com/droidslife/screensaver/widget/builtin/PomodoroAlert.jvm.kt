package com.droidslife.screensaver.widget.builtin

import com.droidslife.screensaver.ui.DwellIconLoader
import com.sun.jna.Native
import com.sun.jna.win32.StdCallLibrary
import java.awt.SystemTray
import java.awt.TrayIcon
import java.awt.image.BufferedImage
import javax.sound.sampled.AudioFormat
import javax.sound.sampled.AudioSystem
import javax.sound.sampled.SourceDataLine
import kotlin.math.PI
import kotlin.math.exp
import kotlin.math.sin

/**
 * JVM alert: a soft synthesized two-tone bell plus an optional tray
 * notification. Everything runs on a daemon thread and is wrapped in
 * runCatching so a headless or audio-less environment never propagates an
 * exception into the widget's tick loop.
 */
actual fun firePomodoroAlert(alert: PomodoroAlert) {
    Thread {
        if (alert.playSound) runCatching { playChime() }
        if (alert.showNotification) runCatching { showNotification(alert.title, alert.message) }
    }.apply { isDaemon = true }.start()
}

private const val SAMPLE_RATE = 44_100f

/** Two descending bell tones (G5 then C5) with an exponential decay envelope. */
private fun playChime() {
    val format = AudioFormat(SAMPLE_RATE, 16, 1, true, false)
    val line: SourceDataLine = AudioSystem.getSourceDataLine(format)
    line.open(format)
    line.start()
    try {
        line.writeTone(frequencyHz = 784.0, seconds = 0.22, gain = 0.5)
        line.writeTone(frequencyHz = 523.0, seconds = 0.42, gain = 0.5)
        line.drain()
    } finally {
        line.stop()
        line.close()
    }
}

private fun SourceDataLine.writeTone(frequencyHz: Double, seconds: Double, gain: Double) {
    val sampleCount = (SAMPLE_RATE * seconds).toInt()
    val buffer = ByteArray(sampleCount * 2)
    for (i in 0 until sampleCount) {
        val t = i / SAMPLE_RATE.toDouble()
        // Decay envelope so the tone rings out like a bell instead of clicking.
        val envelope = exp(-3.0 * t / seconds)
        val sample = sin(2.0 * PI * frequencyHz * t) * envelope * gain
        val value = (sample * Short.MAX_VALUE).toInt().coerceIn(-32768, 32767)
        buffer[i * 2] = (value and 0xFF).toByte()
        buffer[i * 2 + 1] = ((value shr 8) and 0xFF).toByte()
    }
    write(buffer, 0, buffer.size)
}

// Reused across alerts so we don't accrue tray icons. Alerts fire on separate
// daemon threads, so create-once is guarded to avoid adding two icons in a race.
@Volatile
private var notifierIcon: TrayIcon? = null
private val notifierLock = Any()

private fun showNotification(title: String, message: String) {
    if (!SystemTray.isSupported()) return
    brandWindowsAppId()
    val icon = notifierIcon ?: synchronized(notifierLock) {
        notifierIcon ?: run {
            TrayIcon(loadNotifierImage(), "Dwell").apply {
                isImageAutoSize = true
                SystemTray.getSystemTray().add(this)
                notifierIcon = this
            }
        }
    }
    icon.displayMessage(title, message, TrayIcon.MessageType.INFO)
}

private fun loadNotifierImage(): java.awt.Image {
    DwellIconLoader.load()?.let { return it }
    // Same fallback dot as the daemon tray icon, so toasts never ship an
    // empty image (which reads as a broken Java sender on Windows).
    val image = BufferedImage(16, 16, BufferedImage.TYPE_INT_ARGB)
    val graphics = image.createGraphics()
    graphics.color = java.awt.Color(40, 132, 255)
    graphics.fillOval(2, 2, 12, 12)
    graphics.color = java.awt.Color.WHITE
    graphics.fillOval(6, 6, 4, 4)
    graphics.dispose()
    return image
}

// Without an explicit AppUserModelID, Windows attributes AWT toasts to the
// java/javaw launcher ("OpenJDK Platform Binary") instead of Dwell.
private fun brandWindowsAppId() {
    if (!System.getProperty("os.name", "").contains("windows", ignoreCase = true)) return
    runCatching { WindowsShell32.INSTANCE.SetCurrentProcessExplicitAppUserModelID("DroidsLife.Dwell") }
}

private interface WindowsShell32 : StdCallLibrary {
    fun SetCurrentProcessExplicitAppUserModelID(appId: String): Int

    companion object {
        val INSTANCE: WindowsShell32 = Native.load("shell32", WindowsShell32::class.java)
    }
}
