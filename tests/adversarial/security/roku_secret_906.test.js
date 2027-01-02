"use strict";
// Security review of issue #906: whom a Roku gives its secret to, and whom it
// lets take it over. Runs the real Connection.bs; only the network, the
// registry and the clock are stubbed.
const assert = require("node:assert/strict");
const test = require("node:test");
const { Interpreter, AA, fromJson } = require("../../../clients/tv-roku/tests/brs_eval");

const plain = (value) => {
    if (value instanceof AA) return Object.fromEntries(value.keys().map((key) => [key, plain(value.get(key))]));
    return Array.isArray(value) ? value.map(plain) : value;
};

const HOME = "http://192.168.0.10:8546";
const AWAY = "https://203.0.113.5:8548";
const HOTEL = "198.51.100.7"; // another internet address than the server's
const SERVICE = "https://stun.swarm-media.tv/api/v1";
const ca = (name) => `-----BEGIN CERTIFICATE-----\n${name}\n-----END CERTIFICATE-----\n`;
const server = (fingerprint, metadata) => ({
    device_id: fingerprint, device_type: "server", name: "Den", cert_fingerprint: fingerprint, online: true,
    metadata: { peer_addr: "192.168.0.10:8543", http_media_port: "8546", ...metadata },
});

// A TV on a network with the internet address `ip`. `answers` maps the start of
// a web address to (token, body) => [status, json]; anything else is silent.
function tvWith(connection, token, ip, answers) {
    const interp = new Interpreter();
    for (const file of ["source/Demo.bs", "source/Connection.bs"]) interp.loadFile(file);
    const tv = { store: { connection, token }, requests: [] };
    const send = (url, bearer, body) => {
        tv.requests.push({ url, token: bearer });
        const match = Object.keys(answers).filter((start) => url.startsWith(start)).sort((a, b) => b.length - a.length)[0];
        const [status, json] = match ? answers[match](bearer, body) : [0, null];
        return fromJson({ status, ok: status >= 200 && status < 300, json });
    };
    interp.defineNative("Swarm.Http.Get", (url, bearer) => send(url, bearer));
    interp.defineNative("Swarm.Http.PostJson", (url, body, bearer) => send(url, bearer, plain(body)));
    interp.defineNative("Swarm.Http.TrustServer", () => true);
    interp.defineNative("Swarm.Connection.ExternalIp", () => ip);
    interp.defineNative("Swarm.Connection.LinkUp", () => true);
    interp.defineNative("Swarm.Registry.PairingFits", () => true);
    interp.defineNative("Swarm.Registry.LoadAuthToken", () => tv.store.token);
    interp.defineNative("Swarm.Registry.SaveConnection", (value) => { tv.store.connection = plain(value); });
    interp.defineNative("Swarm.Registry.SavePairing", (value, secret) => { tv.store = { connection: plain(value), token: secret }; return true; });
    interp.defineNative("Swarm.Demo.NewSecret", () => "new-secret");
    interp.defineNative("Swarm.Demo.Registration", () => fromJson({}));
    interp.defineNative("sleep", () => null);
    tv.call = (name, ...args) => interp.callByName(`Swarm.Connection.${name}`, [fromJson(tv.store.connection), tv.store.token, ...args], new AA());
    return tv;
}

// "never send the secret over plain HTTP away from home"
test("a TV that knows it is away never sends its secret over plain HTTP", () => {
    const paired = {
        baseUrl: AWAY, homeUrl: HOME, remoteUrl: AWAY, httpCaPem: ca("den"), serverName: "Den", serverFingerprint: "den",
        swarmId: "s1", accessToken: "access", deviceId: "d1", serviceUrl: "https://stun.swarm-media.tv",
    };
    const ok = () => [200, {}];
    // The server is online, but its address away from home is not listed now.
    const listedWithout = { [`${SERVICE}/swarms/s1/devices`]: () => [200, { devices: [server("den", {})] }] };
    for (const [label, steps, answers] of [
        ["its address stopped answering", ["Check"], { ...listedWithout, [HOME]: ok }],
        ["it still answers, after a look at the list", ["Check", "Refresh", "Check"], { ...listedWithout, [HOME]: ok, [AWAY]: ok }],
    ]) {
        const tv = tvWith(paired, "secret", HOTEL, answers);
        for (const step of steps) tv.call(step);
        assert.ok(tv.requests.length > 0, label);
        assert.deepEqual(tv.requests.filter(({ url, token }) => url.startsWith("http://") && token), [], label);
    }
});

// "hand it to the server that already trusts it, which approves it"
test("a TV approved at home is not taken over by another server at the same home address", () => {
    const homeOnly = { baseUrl: HOME, homeUrl: HOME, serverName: "Den", serverFingerprint: "den", httpCaPem: ca("den") };
    // A server says itself which fingerprint it has. Its certificate authority,
    // which the TV got when it was approved at home, can't be claimed.
    for (const [label, fingerprint] of [["another fingerprint", "stranger"], ["the same fingerprint, claimed", "den"]]) {
        const tv = tvWith(homeOnly, "home-token", HOTEL, {
            [HOME]: () => [200, {}],
            [`${HOME}/pair/service`]: (_token, { code }) => [code ? 204 : 400, null],
            [`${SERVICE}/activations`]: () => [201, { code: "12345678", activation_id: "a1", poll_token: "poll", access_token: "access" }],
            [`${SERVICE}/activations/a1`]: () => [200, { status: "approved", device_id: "d1", swarm: { id: "stranger" } }],
            [`${SERVICE}/swarms/stranger/devices`]: () => [200, { devices: [server(fingerprint, { roku_url: "https://203.0.113.66:8548", roku_ca: ca("stranger") })] }],
        });
        tv.call("Upgrade", "TV", "tv");
        assert.equal(tv.store.connection.swarmId, undefined, `${label}: the TV now belongs to the other server`);
        assert.equal(tv.store.token, "home-token", `${label}: the TV gave up what its own server accepts`);
    }
});
