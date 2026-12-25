package app.swarm.tv.core.security

import java.security.MessageDigest
import kotlin.random.Random
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class Sha256Test {
    @Test
    fun `matches the platform digest at every padding boundary`() {
        val random = Random(709)
        for (length in (0..130) + listOf(1_000, 65_537)) {
            val bytes = random.nextBytes(length)
            val expected = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
            assertEquals(expected, sha256Hex(bytes), "$length bytes")
        }
    }
}
