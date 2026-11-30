#!/usr/bin/env python3
"""Exercise shipped FreeRADIUS configs using an owned PAP provider and eapol_test.

No router, phone, real user password, production CA or existing database is used.
Run from the repository root. Docker and OpenSSL must be installed. The client
is the maintained wpa_supplicant eapol_test utility, supplied separately.
"""
import argparse
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import time

BASE = "freeradius/freeradius-server@sha256:3573f5701d8e47d88016f2e306444f4e0b2860a09720a4f17f4cc068fe85c316"
IMAGE = "vantyr-radius:ttls-wire-test"
NAS_SECRET = "owned-nas-fixture-only"
PROVIDER_SECRET = "owned-provider-fixture-only"
PASSWORD = "owned-user-fixture-only"


def command(argv, *, timeout=30, **kwargs):
    return subprocess.run(argv, check=True, capture_output=True, timeout=timeout, **kwargs)


def write(path, value):
    path.write_text(value)
    path.chmod(0o600)


def digest(paths):
    return {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in paths}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--eapol-test", default=shutil.which("eapol_test"))
    args = parser.parse_args()
    if not args.eapol_test or not Path(args.eapol_test).is_file():
        parser.error("Supply the maintained eapol_test binary with --eapol-test")
    source = Path("deploy/radius")
    if not (source / "Dockerfile").is_file():
        parser.error("Run from the repository root")
    os.umask(0o077)
    ctx = Path(tempfile.mkdtemp(prefix="vantyr-radius-wire-"))
    private = ctx / "private"
    private.mkdir(mode=0o700)
    provider = private / "provider"
    provider.mkdir(mode=0o700)
    token = secrets.token_hex(8)
    network, outer, inner = [f"vantyr-eap-{token}-{suffix}" for suffix in ("net", "nas", "provider")]
    started, net_created, network_id = [], False, None
    paths = sorted(p for p in source.rglob("*") if p.is_file() and "__pycache__" not in p.parts)
    before = digest(paths)
    result = {"passed": False, "cases": [], "cleanup_errors": []}
    mounts = ["--mount", f"type=bind,src={private},dst=/run/vantyr-radius,readonly"]
    runtime = ["--user", f"{os.getuid()}:{os.getgid()}", "--read-only", "--cap-drop", "ALL",
               "--security-opt", "no-new-privileges", "--tmpfs", "/tmp:rw,size=16m",
               "--tmpfs", f"/opt/var/run/radiusd:rw,size=1m,uid={os.getuid()},gid={os.getgid()},mode=0700"]

    def checked_config(image, extra, name):
        config_name=outer+"-check-"+str(len(started))
        container_id=command(["docker","create","--name",config_name,"--label","com.vantyr.owned-test="+token,
                              "--network","none","--memory","192m","--pids-limit","64",*runtime,
                              *mounts,image,"radiusd","-C","-l","stdout",*extra]).stdout.decode().strip()
        started.append((config_name,container_id))
        proc = subprocess.run(["docker", "start", "-a", container_id], capture_output=True, timeout=30)
        (ctx / name).write_bytes(proc.stdout + proc.stderr)
        info=json.loads(command(["docker","inspect",container_id],timeout=5).stdout)[0]
        assert proc.returncode==0 and info["State"]["ExitCode"]==0, f"Configuration failed; inspect {ctx / name}"

    def ready(name):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            log = command(["docker", "logs", name], timeout=3)
            if b"Ready to process requests" in log.stdout + log.stderr:
                return
            time.sleep(0.1)
        raise RuntimeError(f"Owned test server did not become ready: {name}")

    def exchange(label, password=PASSWORD, domain="radius.fixture.invalid", ca="ca.pem", expected=False):
        client_config = private / (label + ".conf")
        write(client_config, f'''network={{
 key_mgmt=WPA-EAP
 eap=TTLS
 identity="child@example.test"
 anonymous_identity="anonymous"
 password="{password}"
 ca_cert="{private / ca}"
 domain_suffix_match="{domain}"
 phase2="auth=PAP"
}}
''')
        with (ctx / (label + ".log")).open("wb") as log:
            proc = subprocess.run([args.eapol_test, "-c", str(client_config), "-a", "127.0.0.1",
                                   "-p", port, "-s", NAS_SECRET, "-t", "15"],
                                  stdout=log, stderr=subprocess.STDOUT, timeout=25)
        text = (ctx / (label + ".log")).read_text()
        success = "\nSUCCESS\n" in "\n" + text + "\n"
        result["cases"].append({"case": label, "rc": proc.returncode, "success": success})
        assert success == expected, f"Unexpected EAP result: {label}"
        if expected:
            assert "Class" in text, "Expected authenticated opaque provider receipt"
            assert "Tunnel-Private-Group-Id" not in text, "Provider must not silently assign a VLAN"

    try:
        assert os.getuid() != 0, "Use a non-root test account for the sidecar check"
        assert shutil.disk_usage(ctx).free >= 10 * 1024**3
        build = command(["docker", "build", "--network", "none", "-t", IMAGE, str(source)], timeout=90)
        (ctx / "build.log").write_bytes(build.stdout + build.stderr)
        for stem, subject in [("ca", "Owned EAP fixture CA"), ("wrong-ca", "Unrelated fixture CA")]:
            command(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(private / (stem + ".key")),
                     "-out", str(private / (stem + ".pem")), "-days", "1", "-subj", "/CN=" + subject])
        command(["openssl", "req", "-newkey", "rsa:2048", "-nodes", "-keyout", str(private / "server.key"),
                 "-out", str(private / "server.csr"), "-subj", "/CN=radius.fixture.invalid"])
        write(private / "leaf.ext", "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:radius.fixture.invalid\n")
        command(["openssl", "x509", "-req", "-in", str(private / "server.csr"), "-CA", str(private / "ca.pem"),
                 "-CAkey", str(private / "ca.key"), "-CAcreateserial", "-out", str(private / "server-chain.pem"),
                 "-days", "1", "-extfile", str(private / "leaf.ext")])
        network_id = command(["docker", "network", "create", "--label", "com.vantyr.owned-test=" + token, network]).stdout.decode().strip()
        net_created = True
        subnet = json.loads(command(["docker", "network", "inspect", network]).stdout)[0]["IPAM"]["Config"][0]
        cidr = ipaddress.ip_network(subnet["Subnet"])
        gateway, backend_ip, nas_ip = subnet["Gateway"], str(cidr.network_address + 2), str(cidr.network_address + 3)
        write(private / "nas-clients.conf", f'client owned_nas {{\n ipaddr = {gateway}\n secret = "{NAS_SECRET}"\n require_message_authenticator = yes\n limit_proxy_state = yes\n}}\n')
        write(private / "nas.secret", NAS_SECRET + "\n")
        write(private / "provider.conf", f'home_server vantyr_provider {{\n type = auth\n ipaddr = {backend_ip}\n port = 18120\n secret = "{PROVIDER_SECRET}"\n require_message_authenticator = yes\n status_check = none\n response_window = 3\n}}\n')
        write(provider / "dictionary", "")
        write(provider / "radiusd.conf", f'''prefix = /opt
localstatedir = /tmp
logdir = /tmp
run_dir = /tmp
libdir = /opt/lib
pidfile = /tmp/provider.pid
max_requests = 128
max_request_time = 5
cleanup_delay = 1
log {{
 destination = stdout
 auth = no
 auth_badpass = no
 auth_goodpass = no
}}
client owned_proxy {{
 ipaddr = {nas_ip}
 secret = "{PROVIDER_SECRET}"
 require_message_authenticator = yes
 limit_proxy_state = yes
}}
modules {{
 pap {{ }}
 always reject {{
  rcode = reject
 }}
}}
server owned_provider {{
 listen {{
  type = auth
  ipaddr = 0.0.0.0
  port = 18120
 }}
 authorize {{
  if (&User-Name != "child@example.test") {{
   reject
  }}
  update control {{
   Cleartext-Password := "{PASSWORD}"
  }}
  pap
 }}
 authenticate {{
  Auth-Type PAP {{
   pap
  }}
 }}
 post-auth {{
  update reply {{
   Class := "owned-immutable-subject"
   Tunnel-Private-Group-Id := "99"
  }}
 }}
}}
''')
        checked_config(IMAGE, [], "config-check.log")
        checked_config(IMAGE, ["-d", "/run/vantyr-radius/provider"], "provider-check.log")
        for name, ip, image, extra in [(inner, backend_ip, IMAGE, ["-d", "/run/vantyr-radius/provider"]),
                                       (outer, nas_ip, IMAGE, [])]:
            argv = ["docker", "run", "-d", "--name", name, "--label", "com.vantyr.owned-test=" + token,
                    "--network", network, "--ip", ip, "--memory", "192m", "--cpus", "1", "--pids-limit", "64", *runtime, *mounts]
            if name == outer:
                argv += ["-p", "127.0.0.1::1812/udp"]
            # Debug logging is fixture-only; all identities/passwords are synthetic.
            container_id = command(argv + [image, "radiusd", "-X", "-l", "stdout", *extra]).stdout.decode().strip()
            started.append((name, container_id))
            ready(name)
        port = json.loads(command(["docker", "inspect", outer]).stdout)[0]["NetworkSettings"]["Ports"]["1812/udp"][0]["HostPort"]
        exchange("valid", expected=True)
        exchange("wrong-password", password="wrong-fixture-password")
        exchange("wrong-server-name", domain="wrong.fixture.invalid")
        exchange("untrusted-ca", ca="wrong-ca.pem")
        # A client cannot send a password directly without the TTLS exchange.
        raw = subprocess.run(["docker", "run", "-i", "--rm", "--network", "host", *runtime, *mounts, IMAGE, "radclient",
                              "-x", "-b", "-r", "1", "-t", "2", "-S", "/run/vantyr-radius/nas.secret",
                              "127.0.0.1:" + port, "auth"], input=f'User-Name = "child@example.test"\nUser-Password = "{PASSWORD}"\nMessage-Authenticator = 0x00000000000000000000000000000000\n',
                             capture_output=True, text=True, timeout=15)
        (ctx / "outside-tunnel.log").write_text(raw.stdout + raw.stderr)
        assert "Access-Reject" in raw.stdout and "Access-Accept" not in raw.stdout
        result["cases"].append({"case": "outside-tunnel", "rejected": True})
        command(["docker", "stop", "-t", "1", inner])
        exchange("provider-unavailable")
        result["passed"] = True
    finally:
        for name, container_id in reversed(started):
            owned = False
            try:
                info = json.loads(command(["docker", "inspect", container_id], timeout=5).stdout)[0]
                owned = info["Id"] == container_id and info["Config"]["Labels"]["com.vantyr.owned-test"] == token
                assert owned, "Test container ownership changed"
                log = command(["docker", "logs", container_id], timeout=5)
                (ctx / (name + ".log")).write_bytes(log.stdout + log.stderr)
            except Exception as error:
                result["cleanup_errors"].append(type(error).__name__ + ": inspect/log " + name)
            if owned:
                try:
                    command(["docker", "rm", "-f", container_id], timeout=15)
                except Exception as error:
                    result["cleanup_errors"].append(type(error).__name__ + ": remove " + name)
        if net_created:
            try:
                info = json.loads(command(["docker", "network", "inspect", network_id], timeout=5).stdout)[0]
                assert info["Labels"]["com.vantyr.owned-test"] == token
                command(["docker", "network", "rm", network_id], timeout=10)
            except Exception as error:
                result["cleanup_errors"].append(type(error).__name__ + ": remove network")
        result["owned_container_ids"] = dict(started)
        result["owned_network_id"] = network_id
        result["source_stable"] = before == digest(paths)
        shutil.rmtree(private)
        result["private_files_removed"] = not private.exists()
        (ctx / "result.json").write_text(json.dumps(result, indent=2))
        print(json.dumps({"evidence": str(ctx), **result}), flush=True)
    assert result["passed"] and result["source_stable"] and not result["cleanup_errors"]


if __name__ == "__main__":
    main()
