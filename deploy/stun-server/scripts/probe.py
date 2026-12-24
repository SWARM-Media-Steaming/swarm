"""Check the public HTTPS, WebSocket, and Swarm UDP reflector endpoints."""

import argparse
import base64
import hashlib
import http.client
import ipaddress
import json
import os
import socket
import ssl
import time

# Renewal is due well before this, so less means it is failing.
MINIMUM_CERTIFICATE_DAYS = 10


def verify_https(host):
    connection = http.client.HTTPSConnection(host, timeout=8)
    try:
        connection.connect()
        expires = ssl.cert_time_to_seconds(connection.sock.getpeercert()["notAfter"])
        if expires - time.time() < MINIMUM_CERTIFICATE_DAYS * 86400:
            raise ValueError("The HTTPS certificate is close to expiry: check cert-manager renewal")
        connection.request("GET", "/health")
        response = connection.getresponse()
        if response.status != 200 or response.read(32) != b"ok":
            raise ValueError(f"GET /health returned {response.status} or an unexpected body")

        key = base64.b64encode(os.urandom(16)).decode()
        connection.request("GET", "/api/v1/ws", headers={
            "Connection": "Upgrade",
            "Upgrade": "websocket",
            "Sec-WebSocket-Key": key,
            "Sec-WebSocket-Version": "13",
        })
        response = connection.getresponse()
        expected_accept = base64.b64encode(
            hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        ).decode()
        if response.status != 101 or response.getheader("Sec-WebSocket-Accept") != expected_accept:
            raise ValueError(f"WebSocket upgrade returned {response.status} or an invalid handshake")
    finally:
        connection.close()


def verify_reflector(ip, port):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.settimeout(4)
        client.connect((ip, port))
        client.send(b"bind")
        observed = json.loads(client.recv(256))

    observed_ip = ipaddress.IPv4Address(observed["ip"])
    observed_port = observed["port"]
    if not observed_ip.is_global or str(observed_ip) == ip:
        raise ValueError(f"UDP {port} reflected {observed_ip} instead of a public client address")
    if type(observed_port) is not int or not 0 < observed_port <= 65535:
        raise ValueError(f"UDP {port} returned an invalid source port")


def verify_host(host, expected_ip, ports):
    addresses = socket.getaddrinfo(host, None, type=socket.SOCK_STREAM)
    resolved_ips = {address[4][0] for address in addresses}
    if expected_ip and resolved_ips != {expected_ip}:
        raise ValueError(f"Point {host} at {expected_ip} with a DNS-only A record. Got {resolved_ips}.")
    for ip in sorted(resolved_ips):
        if ipaddress.ip_address(ip).version == 4:
            for port in ports:
                verify_reflector(ip, port)
    if not any(address[0] == socket.AF_INET for address in addresses):
        raise ValueError(f"{host} needs an IPv4 DNS A record for UDP reflection")
    verify_https(host)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host")
    parser.add_argument("--expected-ip")
    parser.add_argument("--ports", nargs="+", type=int, default=[9443, 3478])
    parser.add_argument("--timeout", type=int, default=0)
    args = parser.parse_args()

    deadline = time.monotonic() + args.timeout
    while True:
        try:
            verify_host(args.host, args.expected_ip, args.ports)
            print(f"{args.host} passed HTTPS health, WSS upgrade, and UDP reflection on {args.ports}")
            break
        except (OSError, ValueError, KeyError, http.client.HTTPException) as error:
            if time.monotonic() >= deadline:
                raise SystemExit(str(error)) from error
            print(f"Waiting for STUN: {error}", flush=True)
            time.sleep(10)
