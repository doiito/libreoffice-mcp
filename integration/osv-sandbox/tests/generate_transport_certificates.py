#!/usr/bin/env python3
"""Rebuild PUBLIC TEST credentials. Never use this CA/key material in deployment.

Run with .venv-agent/bin/python. cryptography is already hash-locked by the
Agent SDK. These intentionally public, deterministic test keys are not secrets.
"""
from datetime import datetime, timezone
from ipaddress import ip_address
from pathlib import Path
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

ROOT = Path(__file__).resolve().parents[3]
TARGET = ROOT / "crates/lo-bridge/tests/fixtures/tls"


def certificate(label, scalar, serial, issuer=None, issuer_key=None, ca=False, usage=None, server=False):
    key = ec.derive_private_key(scalar, ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "LOMCP PUBLIC TEST " + label)])
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(issuer or name)
            .public_key(key.public_key()).serial_number(serial)
            .not_valid_before(datetime(2020, 1, 1, tzinfo=timezone.utc))
            .not_valid_after(datetime(2099, 1, 1, tzinfo=timezone.utc))
            .add_extension(x509.BasicConstraints(ca=ca, path_length=0 if ca else None), critical=True)
            .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=False,
                           key_encipherment=False, data_encipherment=False, key_agreement=False,
                           key_cert_sign=ca, crl_sign=ca, encipher_only=False, decipher_only=False), critical=True))
    if usage:
        cert = cert.add_extension(x509.ExtendedKeyUsage([usage]), critical=False)
    if server:
        cert = cert.add_extension(x509.SubjectAlternativeName([x509.IPAddress(ip_address("127.0.0.1"))]), critical=False)
    return key, cert.sign(issuer_key or key, hashes.SHA256())


def main():
    TARGET.mkdir(parents=True, exist_ok=True)
    key, ca = certificate("CA", 1001, 1, ca=True)
    other_key, other_ca = certificate("UNTRUSTED CA", 1002, 2, ca=True)
    server_key, server = certificate("SERVER", 1003, 3, ca.subject, key, usage=ExtendedKeyUsageOID.SERVER_AUTH, server=True)
    client_key, client = certificate("CLIENT", 1004, 4, ca.subject, key, usage=ExtendedKeyUsageOID.CLIENT_AUTH)
    wrong_key, wrong_client = certificate("UNTRUSTED CLIENT", 1005, 5, other_ca.subject, other_key, usage=ExtendedKeyUsageOID.CLIENT_AUTH)
    for name, value in {"ca.pem": ca, "other-ca.pem": other_ca, "server.pem": server, "client.pem": client, "wrong-client.pem": wrong_client}.items():
        (TARGET/name).write_bytes(value.public_bytes(serialization.Encoding.PEM))
    for name, value in {"server-key.pem": server_key, "client-key.pem": client_key, "wrong-client-key.pem": wrong_key}.items():
        (TARGET/name).write_bytes(value.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    print("public test-only certificates written to " + str(TARGET.relative_to(ROOT)))


if __name__ == "__main__":
    main()
