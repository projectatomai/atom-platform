#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Assert a short, explicit set of invariants on a running local test guest."""
import argparse
import re
import subprocess

SERIAL = re.compile(r"^(?:127\.0\.0\.1|localhost):([0-9]{1,5})$")
DENIED_PACKAGES = {
    "com.android.vending",
    "com.google.android.gms",
    "com.google.android.gsf",
    "com.google.android.gsf.login",
    "com.google.android.setupwizard",
    "com.google.android.apps.restore",
    "com.google.android.backuptransport",
}


def run_check(adb, serial):
    match = SERIAL.fullmatch(serial)
    if not match or not 1 <= int(match.group(1)) <= 65535:
        raise ValueError("Use the explicit, local Cuttlefish ADB endpoint from adb devices.")

    def shell(*command):
        result = subprocess.run(
            [adb, "-s", serial, "shell", *command], check=True,
            capture_output=True, text=True, timeout=20,
        )
        return result.stdout.replace("\r", "").strip()

    expected = {
        "sys.boot_completed": "1",
        "ro.product.name": "atom_cf_x86_64_phone",
        "ro.build.type": "userdebug",
    }
    for key, wanted in expected.items():
        if shell("getprop", key) != wanted:
            raise RuntimeError(f"Unexpected {key}; expected {wanted}")
    if shell("getenforce") != "Enforcing":
        raise RuntimeError("SELinux did not report Enforcing")
    found = {
        line.removeprefix("package:")
        for line in shell("pm", "list", "packages", "-u").splitlines()
        if line.startswith("package:")
    }
    if not found or not {"android", "com.android.settings", "com.android.systemui"} <= found:
        raise RuntimeError("Missing expected Android platform packages or invalid package output")
    denied = DENIED_PACKAGES & found
    denied |= {p for p in found if p.startswith("com.apple.")}
    if denied:
        raise RuntimeError(f"Unexpected provider packages: {', '.join(sorted(denied))}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adb", default="adb")
    parser.add_argument("--serial", required=True)
    args = parser.parse_args()
    try:
        run_check(args.adb, args.serial)
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as e:
        parser.exit(1, f"Image check failed: {e}\n")
    print("Guest boot, product, SELinux and provider-package checks passed.")


if __name__ == "__main__":
    main()
