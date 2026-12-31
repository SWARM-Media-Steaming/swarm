// Issue #888: "Unmounted, missing and permission-denied folders still alert
// immediately, and reconnecting still works." A stale SMB session that hangs
// every read only ever reports `slow`, and the automatic reconnect skips slow
// shares, so the Repair SMB button is the user's way to reconnect it.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const ui = path.join(__dirname, "../../../apps/server/ui");
const { JSDOM } = require(path.join(ui, "test/node_modules/jsdom"));

test("adv888 a share whose reads hang can still be repaired from Settings", async (t) => {
  const html = fs.readFileSync(path.join(ui, "index.html"), "utf8").replace(/<script src=[^>]*><\/script>/g, "");
  const { window } = new JSDOM(html, { runScripts: "dangerously", url: "http://localhost/" });
  t.after(() => window.close()); // app.js timers would keep node running.
  const root = { label: "nas", path: "/Volumes/share/movies", reconnect_url: "smb://nas/share" };
  let slow = false;
  window.__TAURI__ = {
    core: {
      invoke: async (command) => {
        if (command === "list_media_roots") return [root];
        if (command === "get_media_root_health") {
          return [{ ...root, available: false, slow, permission_denied: false, error: "read", network_protocol: "SMB" }];
        }
        return new Promise(() => {}); // Nothing else matters here.
      },
    },
    event: { listen: async () => () => {} },
  };
  for (const file of ["app.js", "details.js"]) {
    const script = window.document.createElement("script");
    script.textContent = fs.readFileSync(path.join(ui, file), "utf8");
    window.document.body.appendChild(script);
  }
  const repair = () => window.document.querySelector('[data-repair-smb="nas"]');

  await window.refreshMediaRoots();
  assert.ok(repair(), "control: a failed SMB root offers Repair SMB");

  slow = true;
  await window.refreshMediaRoots();
  assert.ok(repair(), "a hung SMB share offers no way to reconnect it");
});
