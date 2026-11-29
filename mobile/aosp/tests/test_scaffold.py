# SPDX-License-Identifier: Apache-2.0
from importlib.util import spec_from_file_location, module_from_spec
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

BASE = Path(__file__).resolve().parents[1]
spec = spec_from_file_location("check_image", BASE / "scripts/check-image.py")
check = module_from_spec(spec)
spec.loader.exec_module(check)
UPSTREAM = "device/google/cuttlefish/vsoc_x86_64_only/phone/aosp_cf.mk"


class ProductInstall(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for f in (".repo/manifest.xml", "build/envsetup.sh", UPSTREAM):
            p = self.root / f
            p.parent.mkdir(parents=True, exist_ok=True)
            p.touch()
        self.dest = self.root / "device/atom/cuttlefish"

    def stage(self):
        return subprocess.run(
            ["bash", str(BASE / "scripts/install-product.sh"), str(self.root)],
            capture_output=True, text=True, check=False,
        )

    def test_fresh_and_idempotent(self):
        self.assertEqual(self.stage().returncode, 0)
        self.assertEqual(self.stage().returncode, 0)
        for f in ("AndroidProducts.mk", "atom_cf_x86_64_phone.mk"):
            self.assertEqual((self.dest / f).read_bytes(), (BASE / "device/atom/cuttlefish" / f).read_bytes())
        self.assertEqual((self.root / UPSTREAM).read_bytes(), b"")

    def test_refuses_conflict_without_writing(self):
        self.dest.mkdir(parents=True)
        f = self.dest / "atom_cf_x86_64_phone.mk"
        f.write_text("locally edited")
        self.assertEqual(self.stage().returncode, 1)
        self.assertFalse((self.dest / "AndroidProducts.mk").exists())
        self.assertEqual(f.read_text(), "locally edited")

    def test_refuses_unsynced_source(self):
        (self.root / UPSTREAM).unlink()
        self.assertEqual(self.stage().returncode, 1)
        self.assertFalse(self.dest.exists())

    def test_refuses_symlink_destination(self):
        target = self.root / "not-device"
        target.mkdir()
        (self.root / "device/atom").symlink_to(target, target_is_directory=True)
        self.assertEqual(self.stage().returncode, 1)
        self.assertEqual(list(target.iterdir()), [])

    def test_make_contract(self):
        self.assertEqual(self.stage().returncode, 0)
        (self.root / UPSTREAM).write_text("PRODUCT_DEVICE := vsoc_x86_64_only\n")
        (self.root / "Makefile").write_text(
            "LOCAL_DIR := device/atom/cuttlefish\n"
            "include $(LOCAL_DIR)/AndroidProducts.mk\n"
            "inherit-product = $(eval include $(1))\n"
            "include $(PRODUCT_MAKEFILES)\n"
            "default:\n"
            "\t@printf '%s\\n' '$(PRODUCT_NAME)' '$(PRODUCT_DEVICE)' '$(COMMON_LUNCH_CHOICES)'\n"
        )
        p = subprocess.run(["make", "default"], cwd=self.root, capture_output=True, text=True, check=True)
        self.assertEqual(p.stdout.splitlines(), [
            "atom_cf_x86_64_phone", "vsoc_x86_64_only", "atom_cf_x86_64_phone-aosp_current-userdebug"
        ])


class GuestAudit(unittest.TestCase):
    def setUp(self):
        self.out = {
            ("getprop", "sys.boot_completed"): "1\r\n",
            ("getprop", "ro.product.name"): "atom_cf_x86_64_phone",
            ("getprop", "ro.build.type"): "userdebug",
            ("getenforce",): "Enforcing",
            ("pm", "list", "packages", "-u"): "package:android\r\npackage:com.android.settings\npackage:com.android.systemui\n",
        }

    def audit(self, serial="127.0.0.1:6520"):
        def run(argv, **_):
            self.assertEqual(argv[:4], ["fake-adb", "-s", serial, "shell"])
            return subprocess.CompletedProcess(argv, 0, self.out[tuple(argv[4:])], "")
        with patch.object(check.subprocess, "run", side_effect=run):
            check.run_check("fake-adb", serial)

    def test_clean_guest(self):
        self.audit()

    def test_rejects_wrong_device(self):
        self.out["getprop", "ro.product.name"] = "aosp_cf_x86_64_only_phone"
        with self.assertRaisesRegex(RuntimeError, "ro.product.name"):
            self.audit()

    def test_rejects_incomplete_boot(self):
        self.out["getprop", "sys.boot_completed"] = ""
        with self.assertRaisesRegex(RuntimeError, "sys.boot_completed"):
            self.audit()

    def test_rejects_nonlocal_or_invalid_device(self):
        for serial in ("192.168.1.5:6520", "USB123", "127.0.0.1:0", "localhost:65536"):
            with self.subTest(serial=serial), self.assertRaises(ValueError):
                self.audit(serial)

    def test_rejects_provider(self):
        for pkg in check.DENIED_PACKAGES | {"com.apple.account"}:
            with self.subTest(pkg=pkg):
                key = ("pm", "list", "packages", "-u")
                allowed = self.out[key]
                self.out[key] += f"package:{pkg}\n"
                with self.assertRaisesRegex(RuntimeError, "Unexpected provider"):
                    self.audit()
                self.out[key] = allowed

    def test_rejects_bad_package_output(self):
        self.out["pm", "list", "packages", "-u"] = "error..."
        with self.assertRaisesRegex(RuntimeError, "platform packages"):
            self.audit()

    def test_rejects_permissive(self):
        self.out["getenforce",] = "Permissive"
        with self.assertRaisesRegex(RuntimeError, "SELinux"):
            self.audit()


if __name__ == "__main__":
    unittest.main()
