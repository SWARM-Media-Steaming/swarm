"""Issue #769: "Fail the build if a library has no known licence."

Adds a library with no licence to the release app through a throwaway Gradle
init script, then runs the task that writes the app's open-source list.
"""
import os
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


class UnknownLicenceBuildTest(unittest.TestCase):
    def test_a_library_without_a_licence_stops_the_build(self):
        with tempfile.TemporaryDirectory() as folder:
            repo = Path(folder).resolve()
            module = repo / "acme/unlicensed/1"
            module.mkdir(parents=True)
            jar = module / "unlicensed-1.jar"
            with zipfile.ZipFile(jar, "w") as archive:
                archive.writestr("acme.txt", "no licence here")
            (module / "unlicensed-1.pom").write_text(
                "<project><modelVersion>4.0.0</modelVersion><groupId>acme</groupId>"
                "<artifactId>unlicensed</artifactId><version>1</version></project>"
            )
            cases = [
                ("the app as it is", None, True),
                ("a library from a repository", "'acme:unlicensed:1'", False),
                ("a library added as a jar file", f"project.files('{jar.as_posix()}')", False),
            ]
            for label, dependency, builds in cases:
                with self.subTest(label):
                    init = repo / "extra.gradle"
                    add = f"project.dependencies.add('implementation', {dependency})" if dependency else ""
                    init.write_text(
                        "settingsEvaluated { it.dependencyResolutionManagement.repositories.maven "
                        f"{{ url = uri('{repo.as_posix()}') }} }}\n"
                        "gradle.beforeProject { project -> if (project.path == ':app') "
                        f"project.afterEvaluate {{ {add} }} }}\n"
                    )
                    result = subprocess.run(
                        [str(ROOT / "clients/tv-android/gradlew"), "-p", str(ROOT / "clients/tv-android"),
                         "--init-script", str(HERE / "init.gradle"), "--init-script", str(init),
                         ":app:generateReleaseCredits"],
                        cwd=ROOT, env=dict(os.environ), capture_output=True, text=True, timeout=800,
                    )
                    self.assertEqual(builds, result.returncode == 0, result.stdout[-1500:] + result.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
