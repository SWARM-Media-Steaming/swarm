#!/usr/bin/env python3
"""Issue #536, Fire TV: run the real Up next / section-label poll loop.

PlayerSeekTest covers the pure `creditsUpNextSegment` helper. This suite
executes the code that actually uses it: the body of the position poll loop
in PlayerScreen.kt (`LaunchedEffect(player, entry.fingerprint) { while (true)
{ ... } }`), which decides when the Up next prompt pops and which section
label ("Recap" / "Credits") is shown. The body and every top-level helper and
constant it calls are copied verbatim out of PlayerScreen.kt and compiled
with Issue536CreditsPollDriver.kt, which stubs only the Media3/Compose/core
types the body touches.

Usage: test_issue_536_fire_tv_credits_poll.py up-next|label
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PLAYER_SCREEN = (
    ROOT / "clients/tv-android/app/src/main/kotlin/app/swarm/tv/app/ui/screens/PlayerScreen.kt"
)
# The marker and HLS window rules are shared with the phone and tablet app since #709.
PLAYBACK_RULES = (
    ROOT
    / "clients/tv-android/core/src/commonMain/kotlin/app/swarm/tv/app/ui/screens/PlaybackRules.kt"
)
DRIVER = Path(__file__).with_name("Issue536CreditsPollDriver.kt")
STUBBED = {"C", "SkipSegment", "SkipSegmentKind", "MediaKind"}


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.stderr.flush()
    sys.exit(1)


def matching_brace(text: str, open_index: int) -> int:
    depth = 0
    for index in range(open_index, len(text)):
        char = text[index]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return index
    fail("unbalanced braces in PlayerScreen.kt")
    return -1


def poll_loop_body(source: str) -> str:
    anchor = source.find("LaunchedEffect(player, entry.fingerprint) {")
    if anchor == -1:
        fail("could not find the position poll loop LaunchedEffect(player, entry.fingerprint)")
    loop = source.find("while (true) {", anchor)
    if loop == -1:
        fail("poll loop no longer uses while (true)")
    open_brace = source.find("{", loop)
    body = source[open_brace + 1 : matching_brace(source, open_brace)]
    if "sectionLabel" not in body or "showContinuePrompt = true" not in body:
        fail("poll loop no longer sets both sectionLabel and the credits Up next prompt")
    kept = [line for line in body.splitlines() if not re.match(r"\s*delay\(", line)]
    return "\n".join(kept)


def top_level_declaration(source: str, pattern: str) -> str | None:
    match = re.search(pattern, source, re.M)
    if not match:
        return None
    start = match.start()
    depth = 0
    index = start
    while index < len(source):
        char = source[index]
        if char in "({[":
            depth += 1
        elif char in ")}]":
            depth -= 1
        elif source.startswith("\n\n", index) and depth == 0:
            return source[start:index]
        index += 1
    return source[start:]


def helpers_for(source: str, body: str) -> str:
    collected: dict[str, str] = {}
    pending = [body]
    while pending:
        text = pending.pop()
        for name in set(re.findall(r"\b([a-z][A-Za-z0-9]*)\s*\(", text)):
            if name in collected:
                continue
            decl = top_level_declaration(source, rf"^(?:internal |private )?fun {name}\(")
            if decl:
                collected[name] = decl
                pending.append(decl)
        for name in set(re.findall(r"\b([A-Z][A-Z0-9_]{2,})\b", text)):
            if name in collected or name in STUBBED:
                continue
            decl = top_level_declaration(source, rf"^(?:internal |private )?const val {name}\b")
            if decl:
                collected[name] = decl
                pending.append(decl)
    for required in ("creditsUpNextSegment", "activeSkipSegment"):
        if required not in collected:
            fail(f"poll loop no longer calls {required}")
    return "\n\n".join(collected.values())


def generated_source() -> str:
    source = PLAYER_SCREEN.read_text() + "\n\n" + PLAYBACK_RULES.read_text()
    body = poll_loop_body(source)
    helpers = helpers_for(source, body)
    return f"""// Generated from PlayerScreen.kt by test_issue_536_fire_tv_credits_poll.py.
{helpers}

class Issue536PollState(
    val entry: FakeEntry,
    val controllerPlayer: FakePlayer,
    val hasNext: Boolean,
) {{
    var isLoading = false
    var showPauseOverlay = false
    var showContinuePrompt = false
    var offeredIntro: SkipSegment? = null
    var offeredPostCredits: SkipSegment? = null
    var dismissedIntro: SkipSegment? = null
    var dismissedPostCredits: SkipSegment? = null
    var sectionLabel: String? = null
    var continuePromptCreditsSegment: SkipSegment? = null
    var dismissedCreditsSegment: SkipSegment? = null
    var preloads = 0

    fun onPreloadNext() {{
        preloads += 1
    }}

    fun pollOnce() {{
{body}
    }}
}}
"""


def jars_named(name: str) -> list[str]:
    # Android tooling also publishes "annotations" jars; only JetBrains' has NotNull.
    group = "org.jetbrains/" if name == "annotations" else ""
    cache = Path.home() / ".gradle/caches/modules-2/files-2.1"
    return [
        str(p)
        for p in sorted(cache.glob(f"{group}**/{name}-*.jar"))
        if "sources" not in p.name and "javadoc" not in p.name
    ]


def kotlin_compiler() -> list[str]:
    embedded = jars_named("kotlin-compiler-embeddable")
    if not embedded:
        fail("kotlin compiler is absent from the Gradle cache (build clients/tv-android once)")
    extras: list[str] = []
    for name in (
        "kotlin-stdlib",
        "kotlin-reflect",
        "kotlin-script-runtime",
        "kotlinx-coroutines-core-jvm",
        "annotations",
        "trove4j",
    ):
        extras.extend(jars_named(name)[:3])
    return ["java", "-cp", ":".join([embedded[-1], *extras]), "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler"]


def main() -> None:
    mode = sys.argv[1] if len(sys.argv) > 1 else ""
    if mode not in ("up-next", "label"):
        fail("usage: test_issue_536_fire_tv_credits_poll.py up-next|label")
    generated = generated_source()
    with tempfile.TemporaryDirectory() as temp:
        gen_file = Path(temp) / "Issue536PollState.kt"
        gen_file.write_text(generated)
        out = Path(temp) / "classes"
        out.mkdir()
        stdlib = jars_named("kotlin-stdlib")
        compiled = subprocess.run(
            kotlin_compiler()
            + ["-no-stdlib", "-no-reflect", "-cp", ":".join(stdlib), "-d", str(out), str(gen_file), str(DRIVER)],
            capture_output=True,
            text=True,
        )
        if compiled.returncode:
            fail(f"poll-loop driver did not compile:\n{compiled.stdout}\n{compiled.stderr}\n--- generated ---\n{generated}")
        run = subprocess.run(
            ["java", "-cp", f"{out}:{':'.join(stdlib)}", "Issue536CreditsPollDriverKt", mode],
            capture_output=True,
            text=True,
        )
        print(run.stdout.strip())
        if run.returncode or "ALL_OK" not in run.stdout:
            fail(f"issue #536 Fire TV poll loop ({mode}) failed\n{run.stderr}")
    print(f"PASS: issue #536 Fire TV poll loop ({mode})")


if __name__ == "__main__":
    main()
