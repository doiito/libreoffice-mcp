#!/usr/bin/env python3
"""Explicit online preparation; installers and packaging never download files."""
import argparse
from pathlib import Path
import subprocess
import sys
from offline_release import ROOT, ARCHES

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--arch", choices=["all", *ARCHES], default="all")
parser.add_argument("--output", type=Path, default=ROOT/"test-runtime/assets/agent-wheels")
args = parser.parse_args()
for arch in ARCHES if args.arch == "all" else [args.arch]:
    subprocess.run([sys.executable, "-m", "pip", "download", "--require-hashes", "--only-binary=:all:", "--index-url", "https://pypi.org/simple", "--python-version", "3.11", "--implementation", "cp", "--abi", "cp311", "--platform", "manylinux_2_17_"+arch, "--platform", "manylinux_2_28_"+arch, "--platform", "manylinux2014_"+arch, "--dest", str(args.output/arch), "-r", str(ROOT/"examples/agent-requirements.txt")], check=True)
