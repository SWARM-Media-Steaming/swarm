#!/usr/bin/env python3
"""Run SWARM's real-device parity regressions on the Backyard Roku."""

import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import socket
import subprocess
import time
import unittest
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import Request, urlopen
from xml.etree import ElementTree


class Roku:
    def __init__(self, host):
        self.address = f"http://{host}:8060"

    def request(self, command, press=False):
        request = Request(f"{self.address}/{command}", data=b"" if press else None)
        with urlopen(request, timeout=8) as response:
            return response.read()

    def query(self, command):
        return ElementTree.fromstring(self.request(f"query/{command}"))

    def key(self, name):
        self.request(f"keypress/{name}", press=True)

    def wait(self, description, check, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                result = check()
            except socket.timeout:
                result = None
            except HTTPError as error:
                if error.code not in (404, 503):
                    raise
                result = None
            if result is not None:
                return result
            time.sleep(0.25)
        raise AssertionError(f"Timed out waiting for {description}")

    def keys(self, *names):
        for name in names:
            self.key(name)
            time.sleep(0.14)

    def type_text(self, value):
        for char in value:
            self.key("Lit_" + quote(char, safe=""))

    def node(self, name):
        for node in self.query("app-ui").iter():
            if (node.tag == name or node.get("name") == name) and node.get("visible") != "false":
                return node
        return None


class DeviceParity(unittest.TestCase):
    def open_catalog(self):
        self.relaunch()
        roku = self.roku
        roku.wait("the catalog", lambda: roku.node("BrowseScreen"), timeout=35)
        self.assertEqual(roku.query("active-app").findtext("app"), "SWARM")
        roku.wait("catalog data", lambda: roku.node("topHeader"), timeout=35)

    def relaunch(self):
        roku = self.roku
        def exit_swarm():
            if roku.query("active-app").findtext("app") != "SWARM":
                return True
            try:
                roku.key("Home")
            except socket.timeout:
                pass
            return None

        roku.wait("the previous app to exit", exit_swarm, timeout=25)

        def launch_swarm():
            if roku.query("active-app").findtext("app") == "SWARM":
                return True
            roku.request("launch/dev", press=True)
            return True

        roku.wait("the launch request", launch_swarm, timeout=25)

    def assert_back_exits(self):
        roku = self.roku
        roku.keys("Back")
        roku.wait("Back to exit SWARM",
                  lambda: True if roku.query("active-app").findtext("app") != "SWARM" else None)

    def open_first_card(self):
        self.focus_recent_card()
        self.roku.keys("Select")

    def focus_recent_card(self):
        roku = self.roku
        for node in ("genreRow", "continueWatchingHeader", "watchlistHeader"):
            if roku.node(node) is not None:
                roku.keys("Down")
        roku.keys("Down")

    def playback_position(self, status_id):
        roku = self.roku
        player = roku.query("media-player")
        status = roku.node(status_id)
        if status is not None and status.get("text") == "Playback error.":
            self.fail(f"Roku media player reported an error ({player.findtext('media_error')})")
        value = player.findtext("position")
        if player.get("state") == "play" and value:
            return int(value.split()[0])
        return None

    def test_back_from_the_relaunched_library_exits(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Down", "Back")  # A shelf, then Back up to the top bar.
        self.assertIsNotNone(roku.node("BrowseScreen"))
        self.assertEqual(roku.query("active-app").findtext("app"), "SWARM")
        self.assert_back_exits()

    # Named to run last: it changes which server the TV is connected to.
    def test_zz_forget_the_demo_server_from_settings(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Right", "Right", "Right", "Right", "Select")
        roku.wait("Settings", lambda: roku.node("SettingsScreen"))
        roku.keys("Right", "Right", "Right", "Select")
        connected = roku.wait("the connected server", lambda: settings_lan_connected(roku))
        if not connected.get("text").startswith("Connected to SWARM Demo "):
            self.skipTest("The TV is not connected to SWARM Demo; forgetting would remove its real "
                          "pairing, which needs a person to restore.")
        roku.keys("Down", "Down", "Select")
        try:
            roku.wait("the first screen", lambda: roku.node("DashboardScreen"))
            self.assert_back_exits()
            self.relaunch()
            roku.wait("the first screen after reopening", lambda: roku.node("DashboardScreen"), timeout=35)
            self.assertIsNone(roku.node("BrowseScreen"))
        finally:
            self.restore_demo()

    def restore_demo(self):
        roku = self.roku
        self.relaunch()
        roku.wait("the first screen", lambda: roku.node("DashboardScreen"), timeout=35)
        roku.wait("the demo button", lambda: demo_button(roku))
        roku.keys("Up", "Select")  # It is the last button, so Up wraps to it.
        roku.wait("the demo library", lambda: roku.node("BrowseScreen"), timeout=60)

    def test_catalog_and_movie_detail(self):
        roku = self.roku
        self.open_catalog()
        for name in ("searchBtn", "moviesBtn", "showsBtn", "musicBtn", "buzzBtn", "settingsIcon"):
            self.assertIsNotNone(roku.node(name), name)
        shelf = roku.node("recentRow")
        self.assertIsNotNone(shelf)
        first_card = shelf.find("PosterTile")
        self.assertIsNotNone(first_card, "Recently Added must use portrait artwork")
        self.open_first_card()
        roku.wait("movie details", lambda: roku.node("MovieDetailScreen"))
        title = roku.node("title")
        self.assertTrue(title is not None and title.get("text"))
        buttons = roku.node("buttons")
        details = {node.get("text") for node in buttons.iter("Label")}
        self.assertIn("Play", details)
        self.assertIn("Report a problem", details)
        roku.keys("Select")
        roku.wait("the movie player", lambda: roku.node("PlayerScreen"))
        position = lambda: self.playback_position("statusLabel")
        first = roku.wait("video playback", position, timeout=30)
        roku.wait("video playback to advance", lambda: advanced_position(position, first))
        roku.keys("Back")
        roku.wait("the video pause overlay", lambda: roku.node("pauseOverlay"))
        self.assertEqual(roku.node("pauseRecommendationHeading").get("text"), "More like this")
        paused_position = pause_clock_seconds(roku)
        roku.keys("Fwd")
        time.sleep(0.7)  # The pause overlay commits a burst of seeks after its quiet interval.
        roku.wait("the video to remain paused after seeking",
                  lambda: paused_after_seek(roku, paused_position), timeout=25)
        roku.keys("Down", "Right", "Right", "Right", "Select")
        roku.wait("the report picker", lambda: label(roku, "pausePickerTitle", "Report a problem"))
        roku.keys("Back")
        roku.keys("Back")
        roku.wait("movie details after stopping playback", lambda: roku.node("MovieDetailScreen"))
        roku.keys("Back")
        roku.wait("the original catalog", lambda: roku.node("BrowseScreen"))
        roku.wait("Continue Watching after playing a movie", lambda: roku.node("continueWatchingHeader"))
        roku.wait("the first movie genre shelf", lambda: roku.node("genreShelf0Header"))
        if roku.node("watchlistHeader") is not None:
            roku.keys("Up")
        roku.keys("Up", "Select")
        roku.wait("Continue Watching to open the pause screen", lambda: roku.node("pauseOverlay"), timeout=30)
        roku.keys("Back")
        roku.wait("catalog after closing resumed playback", lambda: roku.node("BrowseScreen"))

    def test_genre_grid_returns_to_the_originating_category(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Down", "Select")
        roku.wait("the movie genre grid", lambda: roku.node("BrowseAllScreen"))
        title = roku.node("browseGridTitle").get("text")
        self.assertTrue(title)
        roku.keys("Right", "Select")
        roku.wait("movie details from the grid", lambda: roku.node("MovieDetailScreen"))
        roku.keys("Back")
        roku.wait("the originating grid", lambda: label(roku, "browseGridTitle", title))
        roku.keys("Back")
        roku.wait("the originating catalog", lambda: roku.node("BrowseScreen"))

    def test_show_season_and_episode_panes(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Right", "Select")
        self.open_first_card()
        roku.wait("show details", lambda: roku.node("SeasonsScreen"))
        self.assertTrue(roku.node("showTitle").get("text"))
        self.assertTrue(len(roku.node("seasonList")))
        self.assertTrue(len(roku.node("episodeList")))
        roku.keys("Right", "Back", "Back")
        roku.wait("the original shows tab", lambda: roku.node("BrowseScreen"))

    def test_search_buzz_and_settings(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Left", "Select")
        roku.wait("the native search keyboard", lambda: roku.node("KeyboardDialog"))
        roku.keys("Back", "Right", "Right", "Right", "Right", "Select")
        roku.wait("Ask Buzz", lambda: roku.node("BuzzScreen"))
        self.assertEqual(roku.node("buzzText").get("text"), "How should I pick tonight?")
        roku.keys("Back")
        roku.wait("catalog after Buzz", lambda: roku.node("BrowseScreen"))
        roku.keys("Right", "Select")
        roku.wait("Settings", lambda: roku.node("SettingsScreen"))
        self.assertIsNotNone(roku.node("stunUrlField"))
        roku.keys("Down", "Select")
        roku.wait("the SWARM service URL keyboard", lambda: roku.node("KeyboardDialog"))
        roku.keys("Back", "Down", "Select")
        roku.wait("the device name keyboard", lambda: roku.node("KeyboardDialog"))
        roku.keys("Back", "Up", "Up", "Right", "Select")
        roku.wait("Family settings", lambda: roku.node("familyStatus"))
        roku.keys("Down", "Select")
        roku.wait("the Kid Mode PIN screen", lambda: roku.node("PinDialog"))
        roku.keys("Back", "Up", "Right", "Right", "Select")
        roku.wait("LAN servers settings", lambda: roku.node("lanServerRows"))
        connected = roku.wait("the connected LAN server", lambda: settings_lan_connected(roku))
        self.assertIn("http://", connected.get("text"))
        roku.keys("Left", "Select")
        roku.wait("the notification inbox", lambda: roku.node("notificationSummary"))
        roku.keys("Back")
        roku.wait("catalog after Settings", lambda: roku.node("BrowseScreen"))

    def test_search_finds_a_movie_at_the_start_of_its_title(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Left", "Select")
        roku.wait("the native search keyboard", lambda: roku.node("KeyboardDialog"))
        roku.type_text("Short Circuit")
        roku.keys("Enter")
        roku.wait("the Fire TV-style Top Rated results shelf",
                  lambda: label(roku, "movieResultsHeader", "Top Rated"))
        clear_label = roku.node("clearSearchBtn").find("Label")
        self.assertEqual(clear_label.get("text"), "Clear “Short Circuit”")
        self.assertIsNone(roku.node("genreRow"))
        results = roku.node("movieResultsRow")
        texts = [node.get("text", "") for node in results.iter("Label")]
        self.assertTrue(any(name.lower().startswith("short circuit") for name in texts), texts)
        roku.keys("Down", "Select")
        roku.wait("movie details from Search", lambda: roku.node("MovieDetailScreen"))
        self.assertTrue(roku.node("title").get("text").lower().startswith("short circuit"))
        roku.keys("Back")
        roku.wait("the restored search results", lambda: roku.node("movieResultsRow"))
        roku.keys("Select")
        roku.wait("the restored result to open again", lambda: roku.node("MovieDetailScreen"))
        roku.keys("Back")
        roku.wait("search results after the second visit", lambda: roku.node("movieResultsRow"))
        roku.keys("Back", "Right", "Right", "Right", "Right", "Select")
        roku.wait("the Movies tab after clearing the query", lambda: label(roku, "recentHeader", "Recently Added"))
        self.assertIsNone(roku.node("clearSearchBtn"))

    def test_search_finds_shows_from_the_movies_tab(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Left", "Select")
        roku.wait("the native search keyboard", lambda: roku.node("KeyboardDialog"))
        roku.type_text("rick and morty")
        roku.keys("Enter")
        results = roku.wait("a show result from the Movies tab", lambda: roku.node("showResultsRow"))
        self.assertTrue(any("rick and morty" in node.get("text", "").lower()
                            for node in results.iter("Label")))
        roku.keys("Down", "Select")
        roku.wait("the result's two-pane season screen", lambda: roku.node("SeasonsScreen"))

    def test_search_overflow_preserves_the_query(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Left", "Select")
        roku.wait("the native search keyboard", lambda: roku.node("KeyboardDialog"))
        roku.type_text("the")
        roku.keys("Enter")
        results = roku.wait("the broad movie search results", lambda: roku.node("movieResultsRow"))
        self.assertEqual(len(results.findall("PosterTile")), 21)
        roku.keys("Down", *(["Right"] * 20), "Select")
        roku.wait("the matching Browse All results", lambda: roku.node("BrowseAllScreen"))
        self.assertEqual(roku.node("browseGridTitle").get("text"), "Top Rated")
        self.assertIsNotNone(roku.node("browseGridTiles").find("PosterTile"))
        roku.keys("Back")
        roku.wait("the query after leaving Browse All", lambda: roku.node("clearSearchBtn"))
        roku.keys("Select")
        roku.wait("focus to return to the same Browse All tile", lambda: roku.node("BrowseAllScreen"))

    def test_search_no_matches_can_be_cleared(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Left", "Select")
        roku.wait("the native search keyboard", lambda: roku.node("KeyboardDialog"))
        roku.type_text("zzzuatnomatchzzz")
        roku.keys("Enter")
        roku.wait("the empty search state",
                  lambda: label(roku, "emptyLabel", "No matches for the current search/filter."))
        roku.keys("Right", "Right", "Right", "Right", "Select")
        roku.wait("the restored catalog categories", lambda: roku.node("genreRow"))
        self.assertIsNone(roku.node("clearSearchBtn"))

    def test_movie_hover_preview_starts_and_stops(self):
        roku = self.roku
        self.open_catalog()
        def neighboring_card_x():
            cards = roku.node("recentRow").findall("PosterTile")
            return float(cards[1].get("translation").strip("{}").split(",")[0])

        resting_x = neighboring_card_x()
        self.focus_recent_card()
        start = time.monotonic()
        self.assertIsNone(roku.node("browsePreview"))
        roku.wait("the inline movie preview to open", lambda: roku.node("browsePreview"), timeout=22)
        self.assertGreaterEqual(time.monotonic() - start, 3.5)
        self.assertGreater(neighboring_card_x(), resting_x)
        first = roku.wait("preview playback", lambda: self.playback_position("statusLabel"))
        roku.wait("preview playback to advance", lambda: advanced_position(lambda: self.playback_position("statusLabel"), first))
        roku.keys("Up")
        roku.wait("preview to stop on focus change", lambda: True if roku.node("browsePreview") is None else None)
        self.assertEqual(neighboring_card_x(), resting_x)

    def test_show_hover_preview_and_pause_seasons(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Right", "Select")
        self.focus_recent_card()
        roku.wait("the inline show preview to open", lambda: roku.node("browsePreview"), timeout=25)
        first = roku.wait("show preview playback", lambda: self.playback_position("statusLabel"))
        roku.wait("show preview advancing", lambda: advanced_position(lambda: self.playback_position("statusLabel"), first))
        roku.keys("Select")
        roku.wait("the show season panes", lambda: roku.node("SeasonsScreen"))
        roku.keys("Right", "Select")
        roku.wait("the episode player", lambda: roku.node("PlayerScreen"))
        first = roku.wait("episode playback", lambda: self.playback_position("statusLabel"), timeout=30)
        roku.wait("episode playback to advance", lambda: advanced_position(lambda: self.playback_position("statusLabel"), first))
        roku.keys("Back")
        roku.wait("the episode pause overlay", lambda: roku.node("pauseOverlay"))
        self.assertTrue(roku.node("pauseEpLabel").get("text"))
        self.assertIsNotNone(roku.node("pauseOption_seasons"))
        roku.keys("Down", "Right", "Right", "Right", "Right", "Left", "Select")
        roku.wait("Seasons from the episode pause menu", lambda: roku.node("SeasonsScreen"))

    def test_movie_watchlist_row(self):
        roku = self.roku
        self.open_catalog()
        self.open_first_card()
        roku.wait("movie details", lambda: roku.node("MovieDetailScreen"))
        buttons = roku.node("buttons")
        was_saved = any(node.get("text") == "Watchlisted" for node in buttons.iter("Label"))
        if not was_saved:
            roku.keys("Right", "Right", "Select")
        try:
            roku.keys("Back")
            row = roku.wait("Watchlist", lambda: roku.node("watchlistRow"))
            self.assertTrue(len(row))
        finally:
            if not was_saved:
                # Restore the viewer's original watchlist entry after checking the row.
                roku.keys("Select")
                roku.wait("the same movie details again", lambda: roku.node("MovieDetailScreen"))
                roku.keys("Right", "Right", "Select", "Back")

    def test_album_track_starts(self):
        roku = self.roku
        self.open_catalog()
        roku.keys("Right", "Right", "Select")
        self.open_first_card()
        roku.wait("artist albums", lambda: roku.node("AlbumsScreen"))
        roku.keys("Right", "Select")

        position = lambda: self.playback_position("musicStatus")
        first = roku.wait("music playback", position)
        roku.wait("music playback position to advance", lambda: advanced_position(position, first))
        roku.wait("music screen", lambda: roku.node("MusicPlayerScreen"))
        roku.key("Play")
        roku.wait("music to pause", lambda: label(roku, "musicStatus", "Paused"))
        roku.key("Back")
        roku.wait("the music mini-player", lambda: roku.node("musicMiniBar"))
        roku.key("Play")
        roku.wait("the expanded music player", lambda: roku.node("musicFullScreen"))
        roku.key("Play")
        first = roku.wait("the current track to resume", position)
        roku.wait("resumed playback to advance", lambda: advanced_position(position, first))
        roku.keys("Right", "Right", "Right", "Select")
        roku.wait("the player to close", lambda: True if roku.node("MusicPlayerScreen") is None else None)


def demo_button(roku):
    buttons = roku.node("buttonList")
    if buttons is None:
        return None
    return next((node for node in buttons.iter("Label") if node.get("text") == "Try the demo server"), None)


def settings_lan_connected(roku):
    server = roku.node("settingsServerUrl")
    if server is not None and server.get("text", "").startswith("Connected to "):
        return server
    return None


def paused_after_seek(roku, original_position):
    player = roku.query("media-player")
    if player.get("state") == "pause" and pause_clock_seconds(roku) > original_position + 10:
        return player
    return None


def pause_clock_seconds(roku):
    node = roku.node("elapsedLabel")
    if node is None:
        return 0
    clock = node.get("text", "0:00")
    return sum(int(part) * 60 ** place for place, part in enumerate(reversed(clock.split(":"))))


def advanced_position(read, first):
    value = read()
    return value if value is not None and value > first else None


def label(roku, name, expected):
    node = roku.node(name)
    return node if node is not None and node.get("text") == expected else None


def run_suite(test_args):
    suite = unittest.TestProgram(
        module=__name__,
        argv=[__file__, *test_args],
        verbosity=2,
        exit=False,
    )
    return suite.result.wasSuccessful()


def roku_revision(project, deploy):
    digest = hashlib.sha256()
    files = sorted(path for path in (project / "src").rglob("*") if path.is_file())
    for path in [*files, project / "bsconfig.json", project / "package-lock.json", deploy]:
        digest.update(os.fsencode(path))
        digest.update(path.read_bytes())
    return digest.hexdigest()


def watch(host, interval, test_args):
    project = Path(__file__).resolve().parents[1]
    deploy = project.parents[1] / "scripts" / "deploy_roku.sh"
    installed_revision = None
    next_test_at = 0
    while True:
        revision = roku_revision(project, deploy)
        if revision != installed_revision or time.monotonic() >= next_test_at:
            print(time.strftime("%Y-%m-%d %H:%M:%S"), "Running Roku parity checks", flush=True)
            passed = False
            try:
                check_backyard(DeviceParity.roku)
                if revision != installed_revision:
                    subprocess.run(["bash", str(deploy), host], check=True, stdin=subprocess.DEVNULL)
                    installed_revision = revision
                passed = run_suite(test_args)
            except (OSError, subprocess.CalledProcessError) as error:
                print(f"Roku test cycle failed: {error}", flush=True)
            next_test_at = time.monotonic() + (interval if passed else min(interval, 30))
            if revision != installed_revision:
                time.sleep(min(interval, 30))
        time.sleep(min(interval, 10))


def check_backyard(roku):
    device = roku.query("device-info")
    if (device.findtext("user-device-location", "").casefold() != "backyard"
            or '55"' not in device.findtext("user-device-name", "")):
        raise ValueError("The target does not identify itself as Backyard 55.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", required=True, help="IP address of Backyard 55")
    parser.add_argument("--watch", type=int, metavar="SECONDS", help="Deploy changed source and rerun on this interval")
    args, test_args = parser.parse_known_args()
    if args.watch is not None and (args.watch < 1 or not os.environ.get("SWARM_ROKU_PASSWORD")):
        parser.error("--watch requires a positive interval and SWARM_ROKU_PASSWORD")
    DeviceParity.roku = Roku(args.host)
    lock_path = Path("/tmp/swarm-backyard-roku-parity.lock")
    try:
        with lock_path.open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            if args.watch is not None:
                watch(args.host, args.watch, test_args)
            else:
                check_backyard(DeviceParity.roku)
                raise SystemExit(0 if run_suite(test_args) else 1)
    except (BlockingIOError, ValueError) as error:
        parser.exit(2, f"{error}\n")
    except KeyboardInterrupt:
        parser.exit(130)
