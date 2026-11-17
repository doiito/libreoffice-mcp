#!/usr/bin/env python3
"""Export an immutable LO image into a new private directory for a Firecracker Linux guest build.

The image is never started. Absolute symlinks are rewritten relative to the
exported root so extraction cannot address the host. No existing output is used.
"""
import argparse
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile


def prepare(image, output):
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._:/@-]*", image):
        raise ValueError("invalid image reference")
    identity = subprocess.check_output(["docker", "image", "inspect", image, "--format", "{{.Id}}"], text=True).strip()
    if not re.fullmatch(r"sha256:[a-f0-9]{64}", identity):
        raise ValueError("image identity is not immutable")
    output.mkdir(mode=0o700)
    container = subprocess.check_output(["docker", "create", identity], text=True).strip()
    count = 0
    total = 0
    try:
        process = subprocess.Popen(["docker", "export", container], stdout=subprocess.PIPE)
        try:
            with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
                for member in archive:
                    count += 1
                    total += member.size
                    if count > 100000 or total > 5 * 1024**3:
                        raise ValueError("runtime export exceeds budget")
                    path = PurePosixPath(member.name)
                    if path.is_absolute() or ".." in path.parts:
                        raise ValueError("unsafe member path")
                    if member.isdev() or member.isfifo():
                        continue  # /dev is supplied by the Linux guest PID 1, never extracted.
                    if member.issym() and member.linkname.startswith("/"):
                        target = PurePosixPath(member.linkname)
                        if ".." in target.parts:
                            raise ValueError("unsafe link target")
                        member.linkname = os.path.relpath(str(target), "/" + str(path.parent))
                    archive.extract(member, output, filter="data")
            if process.wait() != 0:
                raise RuntimeError("docker export failed")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
    finally:
        subprocess.run(["docker", "rm", container], check=True, stdout=subprocess.DEVNULL)
        output.chmod(0o700)
    metadata = {"image": identity, "entries": count, "expanded_bytes": total}
    (output / "lomcp-runtime-export.json").write_text(json.dumps(metadata, indent=2) + "\n")
    print(json.dumps(metadata))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    prepare(args.image, args.output.absolute())
