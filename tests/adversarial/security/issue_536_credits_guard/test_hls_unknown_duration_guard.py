#!/usr/bin/env python3
"""Issue #536 security regression: Fire TV credits sanity guard vs. HLS EVENT window.

The issue requires a guard against untrusted TheIntroDB community data:

  "Sanity-guard so bad community data can't pop the prompt mid-episode:
   accept the marker only if `startMs < duration` and it starts within the
   last ~10 minutes (and past ~50% of runtime)."

PlayerScreen.kt's position poll loop feeds `controllerPlayer.duration` into
`creditsUpNextSegment`. `controllerPlayer` is `FullDurationPlayer`, whose
`getDuration()` returns the catalog's probed duration and, when the catalog
has none, falls back to the underlying Media3 player. For an HLS transcode
that is a growing EVENT playlist (see the comment above `FullDurationPlayer`
in PlayerScreen.kt), so the "last 10 minutes / past halfway" window is
measured against however much ffmpeg has produced so far, not the media.

This harness compiles, verbatim from PlayerScreen.kt:
  * the body of the position poll loop (the LaunchedEffect whose
    `while (true)` sets `sectionLabel` and `showContinuePrompt`),
  * every top-level helper/constant that body calls,
  * any PlayerScreen-local `fun` the body calls,
  * `FullDurationPlayer.getDuration()`,
next to HlsUnknownDurationGuardDriver.kt, which stubs only the Media3/core
types. No device, network or server is used.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
PLAYER_SCREEN = (
    ROOT / "clients/tv-android/app/src/main/kotlin/app/swarm/tv/app/ui/screens/PlayerScreen.kt"
)
# The marker and HLS window rules are shared with the phone and tablet app since #709.
PLAYBACK_RULES = (
    ROOT
    / "clients/tv-android/core/src/commonMain/kotlin/app/swarm/tv/app/ui/screens/PlaybackRules.kt"
)
DRIVER = Path(__file__).with_name("HlsUnknownDurationGuardDriver.kt")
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
    for match in re.finditer(r"LaunchedEffect\(player, entry\.fingerprint\) \{", source):
        open_effect = source.find("{", match.start())
        effect = source[open_effect : matching_brace(source, open_effect) + 1]
        loop = effect.find("while (true) {")
        if loop == -1:
            continue
        open_brace = effect.find("{", loop)
        body = effect[open_brace + 1 : matching_brace(effect, open_brace)]
        if "sectionLabel" in body and "showContinuePrompt = true" in body:
            kept = [line for line in body.splitlines() if not re.match(r"\s*delay\(", line)]
            return "\n".join(kept)
    fail("could not find the position poll loop that sets sectionLabel and the Up next prompt")
    return ""


def declaration_at(source: str, start: int) -> str:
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


def helpers_for(source: str, body: str) -> tuple[str, str]:
    top_level: dict[str, str] = {}
    local: dict[str, str] = {}
    pending = [body]
    while pending:
        text = pending.pop()
        for name in set(re.findall(r"\b([a-z][A-Za-z0-9]*)\s*\(", text)):
            if name in top_level or name in local:
                continue
            match = re.search(rf"^(?:internal |private )?fun {name}\(", source, re.M)
            if match:
                top_level[name] = declaration_at(source, match.start())
                pending.append(top_level[name])
                continue
            match = re.search(rf"^    fun {name}\(", source, re.M)
            if match:
                local[name] = declaration_at(source, match.start())
                pending.append(local[name])
        for name in set(re.findall(r"\b([A-Z][A-Z0-9_]{2,})\b", text)):
            if name in top_level or name in STUBBED:
                continue
            match = re.search(rf"^(?:internal |private )?const val {name}\b", source, re.M)
            if match:
                top_level[name] = declaration_at(source, match.start())
                pending.append(top_level[name])
    return "\n\n".join(top_level.values()), "\n\n".join(local.values())


def full_duration_get_duration(source: str) -> str:
    match = re.search(r"class FullDurationPlayer\b", source)
    if not match:
        fail("FullDurationPlayer is gone from PlayerScreen.kt; update this harness")
    open_class = source.find("{", source.find(")", match.start()))
    cls = source[open_class : matching_brace(source, open_class) + 1]
    found = re.search(r"^    override fun getDuration\(\): Long\b", cls, re.M)
    if not found:
        fail("FullDurationPlayer.getDuration() not found; update this harness")
    return declaration_at(cls, found.start()).strip()


def generated_source() -> str:
    source = PLAYER_SCREEN.read_text() + "\n\n" + PLAYBACK_RULES.read_text()
    body = poll_loop_body(source)
    helpers, locals_ = helpers_for(source, body)
    if "creditsUpNextSegment" not in helpers and "creditsUpNextSegment" not in locals_:
        fail("poll loop no longer calls creditsUpNextSegment")
    get_duration = full_duration_get_duration(source)
    return f"""// Generated from PlayerScreen.kt by test_hls_unknown_duration_guard.py.
{helpers}

/** Real FullDurationPlayer.getDuration() over a stub Media3 delegate whose
 * own duration is the HLS EVENT window generated so far. */
class GuardControllerPlayer(
    private val fullDurationMs: Long?,
    private val positionOffsetMs: Long,
    windowMs: Long,
    var currentPosition: Long,
) : StubForwardingPlayer(windowMs) {{
    {get_duration}

    @get:JvmName("guardDuration")
    val duration: Long get() = getDuration()
}}

class GuardPollState(
    val entry: FakeEntry,
    val controllerPlayer: GuardControllerPlayer,
    val hasNext: Boolean,
    val mediaDurationSecs: Double?,
    val positionOffsetSecs: Double,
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

{locals_}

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
    generated = generated_source()
    with tempfile.TemporaryDirectory(prefix="swarm-536-guard-") as temp:
        gen_file = Path(temp) / "GuardPollState.kt"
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
            fail(f"guard driver did not compile:\n{compiled.stdout}\n{compiled.stderr}\n--- generated ---\n{generated}")
        run = subprocess.run(
            ["java", "-cp", f"{out}:{':'.join(stdlib)}", "HlsUnknownDurationGuardDriverKt"],
            capture_output=True,
            text=True,
        )
        print(run.stdout.strip())
        if run.returncode or "ALL_OK" not in run.stdout:
            fail(f"issue #536 credits guard is bypassable through the HLS window\n{run.stderr}")
    print("PASS: issue #536 Fire TV credits guard holds when the catalog has no duration")


if __name__ == "__main__":
    main()
