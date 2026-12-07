package com.droidslife.screensaver.daemon

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class DeviceLockTest {

    @Test
    fun lockedHintYesVariantsParseTrue() {
        assertTrue(parseLockedHint("yes") == true)
        assertTrue(parseLockedHint("LockedHint=yes") == true)
        assertTrue(parseLockedHint("  YES  ") == true)
    }

    @Test
    fun lockedHintNoVariantsParseFalse() {
        assertFalse(parseLockedHint("no") == true)
        assertFalse(parseLockedHint("LockedHint=no") == true)
    }

    @Test
    fun lockedHintGarbageParsesNull() {
        assertNull(parseLockedHint(""))
        assertNull(parseLockedHint("maybe"))
        assertNull(parseLockedHint("Failed to get session"))
    }

    @Test
    fun screenSaverActiveParsesBoolean() {
        assertEquals(true, parseScreenSaverActive("(true,)"))
        assertEquals(false, parseScreenSaverActive("(false,)"))
    }

    @Test
    fun screenSaverActiveGarbageParsesNull() {
        assertNull(parseScreenSaverActive(""))
        assertNull(parseScreenSaverActive("Error: no such interface"))
    }
}
