package com.droidslife.screensaver.daemon

import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.platform.win32.WinNT
import com.sun.jna.ptr.IntByReference
import com.sun.jna.win32.StdCallLibrary
import java.util.concurrent.TimeUnit

/**
 * Pollable workstation-lock state, cached for [CACHE_MILLIS] so fast tick
 * loops can call it freely. Unknown platforms report false (never locked).
 */
fun isWorkstationLocked(): Boolean {
    val now = System.currentTimeMillis()
    if (now - lockCacheAt < CACHE_MILLIS) return lockCached
    val next = runCatching {
        when {
            osName.contains("windows") -> isWindowsLocked()
            osName.contains("linux") -> isLinuxLocked()
            else -> false
        }
    }.getOrDefault(false)
    lockCached = next
    lockCacheAt = now
    return next
}

private const val CACHE_MILLIS = 2_000L

private val osName: String = System.getProperty("os.name", "").lowercase()

@Volatile
private var lockCached = false

@Volatile
private var lockCacheAt = 0L

// ── Windows: a locked workstation switches the input desktop away from
// "Default" (to "Winlogon", or "Screen-saver" when the saver shows, which
// also counts as not-working here). Same failure-swallowing JNA style as
// WindowsIdleMonitor.

private const val UOI_NAME = 2
private const val GENERIC_READ = Int.MIN_VALUE // 0x80000000

private fun isWindowsLocked(): Boolean {
    val desktop = runCatching {
        WinDesktop.INSTANCE.OpenInputDesktop(0, false, GENERIC_READ)
    }.getOrNull() ?: return false
    try {
        val needed = IntByReference()
        WinDesktop.INSTANCE.GetUserObjectInformation(desktop, UOI_NAME, null, 0, needed)
        val length = needed.value
        if (length <= 0) return false
        val buffer = com.sun.jna.Memory(length.toLong())
        if (!WinDesktop.INSTANCE.GetUserObjectInformation(desktop, UOI_NAME, buffer, length, needed)) {
            return false
        }
        return !buffer.getWideString(0).equals("Default", ignoreCase = true)
    } finally {
        runCatching { WinDesktop.INSTANCE.CloseDesktop(desktop) }
    }
}

private interface WinDesktop : StdCallLibrary {
    fun OpenInputDesktop(dwFlags: Int, fInherit: Boolean, dwDesiredAccess: Int): WinNT.HANDLE?
    fun GetUserObjectInformation(
        hObj: WinNT.HANDLE,
        nIndex: Int,
        pvInfo: Pointer?,
        nLength: Int,
        lpnLengthNeeded: IntByReference,
    ): Boolean
    fun CloseDesktop(hDesktop: WinNT.HANDLE): Boolean

    companion object {
        val INSTANCE: WinDesktop = Native.load("user32", WinDesktop::class.java)
    }
}

// ── Linux: logind knows the precise lock state; the freedesktop screensaver
// flag is a conservative fallback (a blanked screen also means nobody is
// working). Same subprocess style as LinuxIdleMonitor.

private fun isLinuxLocked(): Boolean =
    logindLockedHint() ?: screenSaverActive() ?: false

private fun logindLockedHint(): Boolean? {
    val session = System.getenv("XDG_SESSION_ID")?.takeIf { it.isNotBlank() } ?: return null
    return runCatching {
        val process = ProcessBuilder(
            "loginctl", "show-session", session, "-p", "LockedHint", "--value",
        ).redirectErrorStream(true).start()
        if (!process.waitFor(800, TimeUnit.MILLISECONDS) || process.exitValue() != 0) {
            return@runCatching null
        }
        parseLockedHint(process.inputStream.readBytes().decodeToString())
    }.getOrNull()
}

internal fun parseLockedHint(output: String): Boolean? {
    val value = output.substringAfterLast('=', output).trim().lowercase()
    return when (value) {
        "yes" -> true
        "no" -> false
        else -> null
    }
}

private fun screenSaverActive(): Boolean? {
    return runCatching {
        val process = ProcessBuilder(
            "gdbus", "call", "--session",
            "--dest", "org.freedesktop.ScreenSaver",
            "--object-path", "/ScreenSaver",
            "--method", "org.freedesktop.ScreenSaver.GetActive",
        ).redirectErrorStream(true).start()
        if (!process.waitFor(800, TimeUnit.MILLISECONDS) || process.exitValue() != 0) {
            return@runCatching null
        }
        parseScreenSaverActive(process.inputStream.readBytes().decodeToString())
    }.getOrNull()
}

internal fun parseScreenSaverActive(output: String): Boolean? {
    val trimmed = output.trim()
    return when {
        trimmed.startsWith("(true") -> true
        trimmed.startsWith("(false") -> false
        else -> null
    }
}
