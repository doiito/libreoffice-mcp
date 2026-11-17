#!/usr/bin/env python3
"""Create an isolated short-lived acceptance CA, mTLS leaves and token policy.

Never installs a CA into global trust or overwrites existing output. CA private
key stays local. Only server key/cert, client CA and hashed policy go to the VM
control-plane host. The caller protects the generated directory as a secret.
"""
import argparse
from datetime import datetime, timedelta, timezone
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import secrets

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID


def private_write(path, data):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())


def create(output, dns_name, workers):
    if not re.fullmatch(r"[A-Za-z0-9.-]{1,253}", dns_name) or not 1 <= workers <= 64:
        raise ValueError("invalid acceptance DNS or concurrency")
    output.mkdir(mode=0o700)
    now = datetime.now(timezone.utc)
    expires = now + timedelta(days=7)
    ca_key = ec.generate_private_key(ec.SECP256R1())
    ca_name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "lomcp acceptance CA")])
    ca = (x509.CertificateBuilder().subject_name(ca_name).issuer_name(ca_name)
          .public_key(ca_key.public_key()).serial_number(x509.random_serial_number())
          .not_valid_before(now - timedelta(minutes=5)).not_valid_after(expires)
          .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
          .add_extension(x509.KeyUsage(True, False, False, False, False, True, True, False, False), critical=True)
          .sign(ca_key, hashes.SHA256()))

    def write_key(name, key):
        private_write(output / (name + ".key"), key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))

    write_key("ca", ca_key)
    private_write(output / "ca.crt", ca.public_bytes(serialization.Encoding.PEM))
    for name, purpose in [("server", ExtendedKeyUsageOID.SERVER_AUTH), ("client", ExtendedKeyUsageOID.CLIENT_AUTH)]:
        key = ec.generate_private_key(ec.SECP256R1())
        builder = (x509.CertificateBuilder().subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "lomcp acceptance " + name)]))
                   .issuer_name(ca_name).public_key(key.public_key()).serial_number(x509.random_serial_number())
                   .not_valid_before(now - timedelta(minutes=5)).not_valid_after(expires)
                   .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
                   .add_extension(x509.ExtendedKeyUsage([purpose]), critical=True))
        if name == "server":
            builder = builder.add_extension(x509.SubjectAlternativeName([x509.DNSName(dns_name), x509.DNSName("localhost"), x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]), critical=False)
        certificate = builder.sign(ca_key, hashes.SHA256())
        write_key(name, key)
        private_write(output / (name + ".crt"), certificate.public_bytes(serialization.Encoding.PEM))
    token = secrets.token_urlsafe(48)
    private_write(output / "sandbox.token", (token + "\n").encode())
    policy = {"protocol":"osv-sandbox-auth/v1", "tenants":[{"id":"lomcp-acceptance", "token_sha256":hashlib.sha256(token.encode()).hexdigest(),
              "allowed_entrypoints":["/usr/local/bin/lomcp-lo-worker"], "requests_per_second":10, "burst":16, "max_concurrent":workers}]}
    private_write(output / "auth.json", (json.dumps(policy, indent=2) + "\n").encode())
    summary = {"purpose":"isolated acceptance only", "not_after":expires.isoformat(), "workers":workers,
               "ca_certificate_sha256":hashlib.sha256(ca.public_bytes(serialization.Encoding.DER)).hexdigest()}
    private_write(output / "public-metadata.json", (json.dumps(summary, indent=2) + "\n").encode())
    print(json.dumps(summary))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--dns", required=True)
    parser.add_argument("--workers", type=int, default=2)
    args = parser.parse_args()
    create(args.output, args.dns, args.workers)
