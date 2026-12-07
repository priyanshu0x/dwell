package com.droidslife.screensaver.widget.builtin

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class PomodoroVisibilityTest {

    private fun runningWork() = PomodoroState(
        phase = PomodoroPhase.Work,
        phaseDurationSeconds = 1500,
        remainingSeconds = 1500,
    )

    @Test
    fun holdsFreshWorkWhenDashboardOpen() {
        val held = holdWorkIfAway(runningWork(), deviceLocked = false, dashboardOpen = true)
        assertTrue(held.paused)
        assertEquals(PomodoroPhase.Work, held.phase)
        assertEquals(1500, held.remainingSeconds)
    }

    @Test
    fun holdsFreshWorkWhenDeviceLocked() {
        val held = holdWorkIfAway(runningWork(), deviceLocked = true, dashboardOpen = false)
        assertTrue(held.paused)
    }

    @Test
    fun letsFreshWorkRunWhenPresent() {
        val next = holdWorkIfAway(runningWork(), deviceLocked = false, dashboardOpen = false)
        assertFalse(next.paused)
    }

    @Test
    fun leavesBreaksIdleAndPausedAlone() {
        val brk = PomodoroState(phase = PomodoroPhase.ShortBreak, remainingSeconds = 60)
        assertEquals(brk, holdWorkIfAway(brk, deviceLocked = false, dashboardOpen = true))
        assertEquals(PomodoroState(), holdWorkIfAway(PomodoroState(), deviceLocked = false, dashboardOpen = true))
        val paused = runningWork().copy(paused = true)
        assertEquals(paused, holdWorkIfAway(paused, deviceLocked = false, dashboardOpen = true))
    }
}
