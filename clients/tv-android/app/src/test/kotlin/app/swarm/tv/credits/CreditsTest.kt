package app.swarm.tv.credits

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.File

/** The generator behind Settings, About. The build fails when it throws. */
class CreditsTest {
    private val apache = DeclaredLicence("The Apache Software License, Version 2.0", "http://www.apache.org/licenses/LICENSE-2.0.txt")
    private val mit = DeclaredLicence("MIT License", "http://www.opensource.org/licenses/mit-license.php")
    private val texts = mapOf("Apache-2.0" to "APACHE TEXT", "GPL-3.0" to "GPL TEXT", "MPL-2.0" to "MPL TEXT")

    @Test
    fun `a library without a known licence fails the build`() {
        val cases = mapOf(
            "none declared" to emptyList(),
            "unknown name" to listOf(DeclaredLicence("Acme Commercial", "https://example.com/terms")),
            "another Apache version" to listOf(DeclaredLicence("Apache License 1.1", "https://www.apache.org/licenses/LICENSE-1.1")),
            "MIT without its copyright notice" to listOf(mit),
        )
        cases.forEach { (label, licences) ->
            val error = assertThrows(IllegalStateException::class.java, {
                openSourceCredits(listOf(Library("a:b:1", licences)), texts, emptyMap())
            }, label)
            assertTrue("a:b:1" in error.message.orEmpty(), label)
        }
    }

    @Test
    fun `each library is listed with its notices and every licence text used`() {
        val document = openSourceCredits(
            listOf(
                Library("a:apache:1", listOf(apache), listOf("Uses data under the Mozilla Public License, v. 2.0")),
                Library("a:mit:2", listOf(mit)),
            ),
            texts,
            mapOf("a_mit" to "Copyright (c) Someone"),
        )
        listOf("a:apache 1", "a:mit 2", "Copyright (c) Someone", "APACHE TEXT", "GPL TEXT", "MPL TEXT").forEach {
            assertTrue(it in document, it)
        }
    }

    @Test
    fun `a licence named only by a parent POM is found through the parent`() {
        val (licences, parent) = readPom(
            "<project><parent><groupId>g</groupId><artifactId>p</artifactId><version>3</version></parent></project>"
                .toByteArray(),
        )
        assertEquals(emptyList<DeclaredLicence>() to "g:p:3", licences to parent)
    }

    @Test
    fun `demo credits carry every title on the demo server`() {
        // The unit tests run in the app module.
        val content = File("../../../deploy/demo/content.yaml").readText()
        val credits = demoCredits(content)
        val titles = Regex("(?m)^    title: (.+)$").findAll(content).map { it.groupValues[1].trim('\'', '"') }.toList()
        assertTrue(titles.isNotEmpty())
        titles.forEach { assertTrue(it in credits, it) }

        assertThrows(IllegalStateException::class.java) {
            demoCredits("entries:\n  - {id: x, title: X, license: CC, license_url: 'https://e'}")
        }
    }
}
