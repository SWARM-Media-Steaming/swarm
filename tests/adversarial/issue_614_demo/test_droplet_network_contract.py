"""Issue #614: the demo droplet's firewall, the port SWARM Server listens on,
and the uptime check must agree with each other.

Reads deploy/terraform/digitalocean/demo.tf and the cloud-init template it
renders as text (no Terraform run, no network). Each check ties one file to
another, so a change to one side that forgets the other fails here.

Standard library only. Run: python3 tests/adversarial/issue_614_demo/test_droplet_network_contract.py
"""
import re
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
TERRAFORM = REPO / "deploy" / "terraform" / "digitalocean"


def blocks(text, header_pattern):
    """Yields the body of every `<header> { ... }` block, matching braces."""
    for match in re.finditer(header_pattern + r"\s*\{", text):
        depth, start = 1, match.end()
        index = start
        while depth:
            depth += {"{": 1, "}": -1}.get(text[index], 0)
            index += 1
        yield text[start:index - 1]


def attribute(body, name):
    match = re.search(rf'^\s*{name}\s*=\s*"([^"]*)"', body, re.M)
    return match.group(1) if match else None


def unit_environment(template, unit):
    match = re.search(rf"path: /etc/systemd/system/{re.escape(unit)}\n(.*?)(?=\n  - path:|\nruncmd:)", template, re.S)
    assert match, unit
    return dict(re.findall(r"^\s*Environment=([A-Z_]+)=(\S+)\s*$", match.group(1), re.M))


class DropletNetworkContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.demo = (TERRAFORM / "demo.tf").read_text()
        cls.template = (TERRAFORM / "demo-cloud-init.yaml.tftpl").read_text()
        firewall = list(blocks(cls.demo, r'resource\s+"digitalocean_firewall"\s+"demo"'))
        assert len(firewall) == 1, "expected one demo firewall"
        cls.firewall = firewall[0]
        dynamic = list(blocks(cls.firewall, r'dynamic\s+"inbound_rule"'))
        cls.dynamic_inbound = dynamic
        static_text = cls.firewall
        for body in dynamic:
            static_text = static_text.replace(body, "")
        cls.static_inbound = [
            (attribute(body, "protocol"), attribute(body, "port_range"), body)
            for body in blocks(static_text, r"(?<![\w\"])inbound_rule")
        ]

    # "the firewall (QUIC UDP port open, prefer UDP 443; SSH limited or closed)"
    # and acceptance: "The firewall allows the QUIC UDP port".
    def test_the_open_udp_port_is_the_port_the_server_listens_on_for_quic(self):
        server = unit_environment(self.template, "swarm-demo-server.service")
        host, _, port = server["SWARM_PEER_BIND"].rpartition(":")
        self.assertIn(host, ("0.0.0.0", "[::]"), "QUIC must listen on the public address")
        self.assertEqual(port, "443")
        udp = [(port_range, body) for protocol, port_range, body in self.static_inbound if protocol == "udp"]
        self.assertEqual([p for p, _ in udp], [port])
        self.assertIn('"0.0.0.0/0"', udp[0][1])

    def test_ssh_is_never_open_unless_addresses_are_configured(self):
        self.assertNotIn("22", [port_range for _, port_range, _ in self.static_inbound])
        ssh = [body for body in self.dynamic_inbound if attribute(body, "port_range") == "22"]
        self.assertEqual(len(ssh), 1, "SSH must only come from the optional, address-limited rule")
        self.assertRegex(ssh[0], r"for_each\s*=\s*length\(var\.demo_ssh_allowed_cidrs\)\s*>\s*0")
        self.assertRegex(ssh[0], r"source_addresses\s*=\s*var\.demo_ssh_allowed_cidrs")
        self.assertRegex(self.demo, r'variable "demo_ssh_allowed_cidrs"[^}]*default\s*=\s*\[\]')
        # The media-over-HTTP listeners stay on the machine, not on the internet.
        server = unit_environment(self.template, "swarm-demo-server.service")
        for name in ("SWARM_HTTP_MEDIA_BIND", "SWARM_HTTP_MEDIA_TLS_BIND"):
            self.assertTrue(server[name].startswith("127.0.0.1:"), name)
            self.assertNotIn(server[name].rpartition(":")[2], [p for _, p, _ in self.static_inbound])

    # "Add an uptime check that alerts if the demo server goes offline or its
    # desktop sign-in is rejected."
    def test_the_uptime_check_reaches_the_health_answer_through_the_firewall(self):
        checks = list(blocks(self.demo, r'resource\s+"digitalocean_uptime_check"\s+"demo"'))
        self.assertEqual(len(checks), 1)
        target = attribute(checks[0], "target")
        match = re.fullmatch(r"http://\$\{digitalocean_droplet\.demo\.ipv4_address\}(?::(\d+))?(/\S*)", target or "")
        self.assertIsNotNone(match, target)
        port = match.group(1) or "80"
        self.assertEqual(match.group(2), "/healthz")
        health = unit_environment(self.template, "swarm-demo-health.service")
        self.assertEqual(health["SWARM_DEMO_HEALTH_PORT"], port)
        tcp = [port_range for protocol, port_range, _ in self.static_inbound if protocol == "tcp"]
        self.assertIn(port, tcp)
        # The health answer asks the server on the address it really serves.
        server = unit_environment(self.template, "swarm-demo-server.service")
        health_source = (REPO / "deploy" / "demo" / "droplet" / "health.py").read_text()
        self.assertIn(f'"http://{server["SWARM_HTTP_MEDIA_BIND"]}/health"', health_source)

    # "Start with a basic 2 GB droplet." and "run the demo server on its own
    # DigitalOcean droplet, not in the DOKS cluster".
    def test_the_demo_server_is_its_own_2gb_droplet(self):
        self.assertRegex(self.demo, r'variable "demo_droplet_size"[^}]*default\s*=\s*"s-(1|2)vcpu-2gb"')
        droplet = list(blocks(self.demo, r'resource\s+"digitalocean_droplet"\s+"demo"'))
        self.assertEqual(len(droplet), 1)
        self.assertRegex(droplet[0], r"size\s*=\s*var\.demo_droplet_size")
        self.assertNotRegex(self.demo, r'resource\s+"kubernetes_')


if __name__ == "__main__":
    unittest.main()
