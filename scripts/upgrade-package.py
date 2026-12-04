#!/usr/bin/env python3
"""What a release publishes for the upgrade in the admin: the release notes (`latest.json`), their signature,
and one upgrade package per platform. Standard library and `openssl` 3 only.

  upgrade-package.py check v0.6.0 [--key-in src]
      `release.json` and `Cargo.toml` both say the version of the tag.

  upgrade-package.py build v0.6.0 2026-12-20 dist linux-x86_64=FILE linux-arm64=FILE macos-arm64=FILE [--key-in src]
      Writes into `dist`: latest.json, latest.json.sig and cms-harness-v0.6.0-<platform>.upgrade.zip for each
      platform.

The private key (PEM) is read from the environment variable UPGRADE_SIGNING_KEY and is never written to a file.
`--key-in` refuses a key whose public half, as 64 hex characters, is not in a `.rs` file under that folder: a
package the program would not trust is not worth publishing.
"""
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLATFORMS = ["linux-x86_64", "linux-arm64", "macos-arm64"]
# The program has unixODBC compiled in (LGPL): its notice and licence go with every copy of it. The program reads
# only the three names it knows.
NOTICES = ["LICENSE", "THIRD-PARTY-NOTICES.md", "licenses/LGPL-2.1.txt"]
VERSION = re.compile(r"\d+\.\d+\.\d+")


def stop(message):
    sys.exit(f"upgrade-package: {message}")


def numbers(version):
    return [int(n) for n in version.split(".")]


def notes_of(tag):
    """The hand-written part of the release notes, refused unless it is about this tag."""
    try:
        told = json.loads((ROOT / "release.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        stop(f"release.json cannot be read: {e}")
    unknown = set(told) - {"version", "security", "back_to", "notes"}
    if unknown:
        stop(f"release.json has keys this script does not know: {', '.join(sorted(unknown))}")
    version = told.get("version")
    if not isinstance(version, str) or not VERSION.fullmatch(version):
        stop("release.json: `version` must look like 0.6.0")
    if tag != f"v{version}":
        stop(f"release.json is about {version} but the tag is {tag}: write this release's notes into release.json")
    cargo = re.search(r'(?m)^version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    if not cargo or cargo.group(1) != version:
        stop(f"Cargo.toml says {cargo.group(1) if cargo else 'no version'} but the tag is {tag}")
    if not isinstance(told.get("security"), bool):
        stop("release.json: `security` must be true or false")
    back_to = told.get("back_to")
    if back_to is not None:
        if not isinstance(back_to, str) or not VERSION.fullmatch(back_to):
            stop("release.json: `back_to` must look like 0.5.0, or be left out")
        if numbers(back_to) > numbers(version):
            stop(f"release.json: `back_to` {back_to} is newer than {version}")
    notes = told.get("notes")
    if not isinstance(notes, dict) or set(notes) != {"zh", "en"}:
        stop("release.json: `notes` must have exactly `zh` and `en`")
    for language, line in notes.items():
        if not isinstance(line, str) or not line.strip() or "\n" in line:
            stop(f"release.json: `notes.{language}` must be one line of text")
    return told


def openssl(*args, stdin=None):
    done = subprocess.run(["openssl", *args], input=stdin, capture_output=True)
    if done.returncode != 0:
        stop(f"openssl {args[0]} failed: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


def signing_key(key_in):
    """The private key from the environment and its public half as 64 hex characters."""
    key = os.environ.get("UPGRADE_SIGNING_KEY", "").strip()
    if not key:
        stop("UPGRADE_SIGNING_KEY is not set: nothing is signed, nothing is written")
    key = (key + "\n").encode()
    der = openssl("pkey", "-pubout", "-outform", "DER", stdin=key)
    # An Ed25519 public key in DER is a fixed 12-byte header and the 32 raw bytes.
    if len(der) != 44 or not der.startswith(bytes.fromhex("302a300506032b6570032100")):
        stop("UPGRADE_SIGNING_KEY is not an Ed25519 private key")
    public = der[-32:].hex()
    if key_in and not any(public in f.read_text(encoding="utf-8", errors="ignore").lower() for f in Path(key_in).rglob("*.rs")):
        stop(f"the program does not trust this key: its public half {public} is in no .rs file under {key_in}")
    return key, public


def build(tag, date, out, programs, key_in):
    told = notes_of(tag)
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", date):
        stop(f"the date must look like 2026-12-20, not {date}")
    if sorted(programs) != sorted(PLATFORMS):
        stop(f"a release needs exactly these platforms: {', '.join(PLATFORMS)}; given: {', '.join(sorted(programs)) or 'none'}")
    key, public = signing_key(key_in)

    files = {}
    for platform in PLATFORMS:
        program = Path(programs[platform]).read_bytes()
        if not program:
            stop(f"the program for {platform} is empty")
        files[platform] = {"sha256": hashlib.sha256(program).hexdigest(), "size": len(program)}
    latest = {"version": told["version"], "date": date, "security": told["security"]}
    if "back_to" in told:
        latest["back_to"] = told["back_to"]
    latest["notes"] = {"zh": told["notes"]["zh"], "en": told["notes"]["en"]}
    latest["files"] = files

    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    notes_file, signature_file = out / "latest.json", out / "latest.json.sig"
    notes_file.write_bytes((json.dumps(latest, ensure_ascii=False, indent=2) + "\n").encode())
    # The key goes to openssl through its standard input; `-rawin` signs the bytes themselves, which is all Ed25519 does.
    signature = openssl("pkeyutl", "-sign", "-rawin", "-inkey", "/dev/stdin", "-in", str(notes_file), stdin=key)
    if len(signature) != 64:
        stop(f"the signature is {len(signature)} bytes, not 64")
    signature_file.write_bytes(signature)
    with tempfile.TemporaryDirectory() as scratch:
        pem = Path(scratch) / "public.pem"
        pem.write_bytes(openssl("pkey", "-pubout", stdin=key))
        openssl("pkeyutl", "-verify", "-pubin", "-inkey", str(pem), "-rawin", "-in", str(notes_file), "-sigfile", str(signature_file))

    for platform in PLATFORMS:
        package = out / f"cms-harness-{tag}-{platform}.upgrade.zip"
        with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED) as z:
            program = zipfile.ZipInfo("cms-harness", date_time=tuple(int(n) for n in date.split("-")) + (0, 0, 0))
            program.external_attr = 0o100755 << 16
            program.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(program, Path(programs[platform]).read_bytes())
            z.write(notes_file, "latest.json")
            z.write(signature_file, "latest.json.sig")
            for notice in NOTICES:
                z.write(ROOT / notice, notice)
        # Read the package back the way the program will: three names, and the program is the one the notes describe.
        with zipfile.ZipFile(package) as z:
            if sorted(z.namelist()) != sorted(["cms-harness", "latest.json", "latest.json.sig"] + NOTICES):
                stop(f"{package.name} holds {z.namelist()}")
            program = z.read("cms-harness")
            if hashlib.sha256(program).hexdigest() != files[platform]["sha256"] or len(program) != files[platform]["size"]:
                stop(f"{package.name}: the program is not the one the notes describe")
            if z.read("latest.json") != notes_file.read_bytes() or z.read("latest.json.sig") != signature:
                stop(f"{package.name}: the notes or the signature differ from the ones beside it")
    print(f"signed {told['version']} ({date}) with the key whose public half is {public}")
    for f in sorted(out.iterdir()):
        print(f"  {f.name}  {f.stat().st_size} bytes")


def main(argv):
    key_in = None
    if "--key-in" in argv:
        at = argv.index("--key-in")
        if at + 1 >= len(argv):
            stop("--key-in needs a folder")
        key_in = argv[at + 1]
        del argv[at:at + 2]
    if len(argv) == 2 and argv[0] == "check":
        told = notes_of(argv[1])
        print(f"release.json and Cargo.toml are about {told['version']}")
        if key_in:
            print(f"the program trusts the signing key, whose public half is {signing_key(key_in)[1]}")
        return
    if len(argv) >= 4 and argv[0] == "build":
        if any("=" not in pair for pair in argv[4:]):
            stop("each program is given as <platform>=<file>")
        build(argv[1], argv[2], argv[3], dict(pair.split("=", 1) for pair in argv[4:]), key_in)
        return
    stop("usage: upgrade-package.py check <tag> [--key-in <folder>] | build <tag> <date> <out> <platform>=<file>… [--key-in <folder>]")


if __name__ == "__main__":
    main(sys.argv[1:])
