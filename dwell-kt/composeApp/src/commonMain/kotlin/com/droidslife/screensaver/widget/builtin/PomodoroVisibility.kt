package com.droidslife.screensaver.widget.builtin

internal object PomodoroVisibility {
    var dashboardOpen: Boolean = false
}

internal fun shouldHoldWorkStart(deviceLocked: Boolean, dashboardOpen: Boolean): Boolean =
    deviceLocked || dashboardOpen

internal fun holdWorkIfAway(
    state: PomodoroState,
    deviceLocked: Boolean,
    dashboardOpen: Boolean,
): PomodoroState {
    if (state.phase != PomodoroPhase.Work || state.paused) return state
    if (!shouldHoldWorkStart(deviceLocked, dashboardOpen)) return state
    return state.copy(paused = true)
}

internal fun holdWorkIfAway(state: PomodoroState): PomodoroState =
    holdWorkIfAway(state, isDeviceLocked(), PomodoroVisibility.dashboardOpen)
