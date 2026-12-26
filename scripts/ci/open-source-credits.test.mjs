import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const app = fileURLToPath(new URL("../../clients/tv-android", import.meta.url));

// An empty zip file, which is all a jar needs to be here.
const jar = Buffer.concat([Buffer.from("PK\x05\x06", "latin1"), Buffer.alloc(18)]);

// Runs the real Gradle build, because which libraries it looks at is Gradle's
// answer. Needs Java and the Android SDK, as building the app does.
test("a library with no known licence stops the Fire TV build, however it was added", () => {
  const repo = mkdtempSync(join(tmpdir(), "unlicensed-"));
  try {
    const module = join(repo, "acme/unlicensed/1");
    mkdirSync(module, { recursive: true });
    writeFileSync(join(module, "unlicensed-1.jar"), jar);
    writeFileSync(
      join(module, "unlicensed-1.pom"),
      "<project><modelVersion>4.0.0</modelVersion><groupId>acme</groupId>" +
        "<artifactId>unlicensed</artifactId><version>1</version></project>",
    );
    const init = join(repo, "init.gradle");
    writeFileSync(
      init,
      `settingsEvaluated { it.dependencyResolutionManagement.repositories.maven { url = new File(System.getenv('REPO')).toURI() } }
gradle.beforeProject { project ->
  if (project.path == ':app') project.afterEvaluate {
    def library = System.getenv('LIBRARY')
    project.dependencies.add('implementation', library.endsWith('.jar') ? project.files(library) : library)
  }
}
`,
    );
    const cases = [
      ["from a repository", "acme:unlicensed:1", /acme:unlicensed:1: no known licence/],
      ["as a jar file", join(module, "unlicensed-1.jar"), /unlicensed-1\.jar: no known licence/],
    ];
    for (const [label, library, refusal] of cases) {
      const { status, stdout, stderr } = spawnSync(
        join(app, "gradlew"),
        ["-p", app, "--init-script", init, ":app:generateReleaseCredits"],
        { encoding: "utf8", env: { ...process.env, REPO: repo, LIBRARY: library } },
      );
      assert.notEqual(status, 0, `${label}: the build went on\n${stdout}`);
      assert.match(stderr, refusal, label);
    }
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
});
