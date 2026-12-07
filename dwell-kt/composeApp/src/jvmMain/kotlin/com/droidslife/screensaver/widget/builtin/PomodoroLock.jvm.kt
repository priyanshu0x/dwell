package com.droidslife.screensaver.widget.builtin

import com.droidslife.screensaver.daemon.isWorkstationLocked

actual fun isDeviceLocked(): Boolean = isWorkstationLocked()
