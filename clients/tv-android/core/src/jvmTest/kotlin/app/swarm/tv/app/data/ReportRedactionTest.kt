package app.swarm.tv.app.data

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class ReportRedactionTest {
    @Test
    fun `a report from a phone carries no addresses, tokens or proxy secrets`() {
        val cases = listOf(
            "IPv4 with a port" to ("dial 192.168.1.20:8543 failed" to "dial <address>:8543 failed"),
            "IPv6" to ("dial [fe80::1c2d:3e4f]:8543 and 2001:db8:0:0:0:0:0:1 failed" to "dial [<address>]:8543 and <address> failed"),
            "IPv4 at the end of a sentence" to ("Failed to connect to 192.168.1.20." to "Failed to connect to <address>."),
            // How java.net writes an address and port up to Android 13. A long port is told apart, a short one is not.
            "full IPv6 with a short port" to
                ("connect to /2001:db8:12:34:a1b2:c3d4:e5f6:789:8543" to "connect to /<address>"),
            "full IPv6 with a long port" to
                ("connect to /2001:db8:12:34:a1b2:c3d4:e5f6:789:41234" to "connect to /<address>:41234"),
            "IPv6 before a colon" to ("2001:db8::7: Connection refused" to "<address>: Connection refused"),
            "IPv6 after a colon" to ("peer_addr:2001:db8::7" to "peer_addr:<address>"),
            "IPv4 inside IPv6" to ("dial ::ffff:192.168.1.20 failed" to "dial <address>:<address> failed"),
            "proxy URL" to
                ("GET http://127.0.0.1:41234/0a1b2c/server/stream/abc/media returned 503" to "GET <local playback address> returned 503"),
            "bearer token" to ("Authorization: Bearer abc.def-123" to "Authorization: <redacted> <redacted>"),
            "tokens in JSON" to
                ("""{"code":"1","access_token":"tok, 5ecret","poll_token" : "p\"oll","ok":true}""" to
                    """{"code":"1","access_token":<redacted>,"poll_token" : <redacted>,"ok":true}"""),
            "token in escaped JSON" to ("""{\"access_token\":\"tok-5ecret\"}""" to """{\"access_token\":<redacted>"""),
            "token in JSON that was cut off" to (""""access_token":"tok-5ec""" to """"access_token":<redacted>"""),
            "clock times, versions and method names stay" to
                ("12-25 10:15:32.123 I/Foo: Bar::baz v1.2.3" to "12-25 10:15:32.123 I/Foo: Bar::baz v1.2.3"),
        )
        for ((case, texts) in cases) assertEquals(texts.second, redactForReport(texts.first), case)
    }
}
