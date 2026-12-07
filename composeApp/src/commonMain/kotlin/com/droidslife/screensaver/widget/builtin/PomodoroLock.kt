package com.droidslife.screensaver.widget.builtin

/**
 * True while the OS session is locked (Win+L, lock screen, ...).
 * Platform actuals poll the session state and cache aggressively, so calling
 * this from a fast tick loop stays cheap. Unknown platforms report false.
 */
expect fun isDeviceLocked(): Boolean
