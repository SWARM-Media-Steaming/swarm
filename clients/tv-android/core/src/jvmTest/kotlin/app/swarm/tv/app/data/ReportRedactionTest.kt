package app.swarm.tv.app.data

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class ReportRedactionTest {
    @Test
    fun `a report from a phone carries no addresses, tokens or proxy secrets`() {
        val cases = listOf(
            "IPv4 with a port" to ("dial 192.168.1.20:8543 failed" to "dial <address>:8543 failed"),
            "IPv6" to ("dial [fe80::1c2d:3e4f]:8543 and 2001:db8:0:0:0:0:0:1 failed" to "dial [<address>]:8543 and <address> failed"),
            "proxy URL" to
                ("GET http://127.0.0.1:41234/0a1b2c/server/stream/abc/media returned 503" to "GET <local playback address> returned 503"),
            "bearer token" to ("Authorization: Bearer abc.def-123" to "Authorization: <redacted> <redacted>"),
            "clock times, versions and method names stay" to
                ("12-25 10:15:32.123 I/Foo: Bar::baz v1.2.3" to "12-25 10:15:32.123 I/Foo: Bar::baz v1.2.3"),
        )
        for ((case, texts) in cases) assertEquals(texts.second, redactForReport(texts.first), case)
    }
}
